use super::super::artifacts::Artifact;
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const ANKI_SCHEMA: &str = r#"
CREATE TABLE col (
    id integer primary key,
    crt integer not null,
    mod integer not null,
    scm integer not null,
    ver integer not null,
    dty integer not null,
    usn integer not null,
    ls integer not null,
    conf text not null,
    models text not null,
    decks text not null,
    dconf text not null,
    tags text not null
);
CREATE TABLE notes (
    id integer primary key,
    guid text not null,
    mid integer not null,
    mod integer not null,
    usn integer not null,
    tags text not null,
    flds text not null,
    sfld integer not null,
    csum integer not null,
    flags integer not null,
    data text not null
);
CREATE TABLE cards (
    id integer primary key,
    nid integer not null,
    did integer not null,
    ord integer not null,
    mod integer not null,
    usn integer not null,
    type integer not null,
    queue integer not null,
    due integer not null,
    ivl integer not null,
    factor integer not null,
    reps integer not null,
    lapses integer not null,
    left integer not null,
    odue integer not null,
    odid integer not null,
    flags integer not null,
    data text not null
);
CREATE TABLE revlog (
    id integer primary key,
    cid integer not null,
    usn integer not null,
    ease integer not null,
    ivl integer not null,
    lastIvl integer not null,
    factor integer not null,
    time integer not null,
    type integer not null
);
CREATE TABLE graves (
    usn integer not null,
    oid integer not null,
    type integer not null
);
CREATE INDEX ix_notes_usn on notes (usn);
CREATE INDEX ix_cards_usn on cards (usn);
CREATE INDEX ix_revlog_usn on revlog (usn);
CREATE INDEX ix_cards_nid on cards (nid);
CREATE INDEX ix_cards_sched on cards (did, queue, due);
CREATE INDEX ix_revlog_cid on revlog (cid);
CREATE INDEX ix_notes_csum on notes (csum);
"#;

fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Deterministic positive i64 id derived from SHA-256 of `seed`.
pub(super) fn positive_id_from_hash(seed: &str) -> i64 {
    let digest = Sha256::digest(seed.as_bytes());
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&digest[..8]);
    let value = u64::from_be_bytes(raw) & 0x7fff_ffff_ffff_ffff;
    if value == 0 {
        1
    } else {
        value as i64
    }
}

/// Deterministic 10-character alphanumeric Anki GUID so re-imports update
/// existing notes instead of duplicating them.
pub(super) fn deterministic_guid(seed: &str) -> String {
    const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let digest = Sha256::digest(seed.as_bytes());
    digest
        .iter()
        .take(10)
        .map(|byte| ALPHABET[(*byte as usize) % ALPHABET.len()] as char)
        .collect()
}

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn anki_field(text: &str) -> String {
    html_escape(&text.replace("\r\n", "\n").replace('\r', "\n")).replace('\n', "<br>")
}

/// First 8 hex digits of SHA-256 as a non-negative Anki checksum.
fn field_checksum(text: &str) -> i64 {
    let hex = sha256_hex(text);
    i64::from_str_radix(&hex[..8], 16).unwrap_or(0)
}

fn single_entry(key: String, value: Value) -> String {
    let mut map = Map::new();
    map.insert(key, value);
    Value::Object(map).to_string()
}

fn build_collection(a: &Artifact) -> Result<Vec<u8>, String> {
    let temp = tempfile::NamedTempFile::new().map_err(|e| format!("PERSISTENCE: {e}"))?;
    let path = temp.path().to_path_buf();
    let cards = a
        .body
        .get("cards")
        .and_then(Value::as_array)
        .ok_or("Invalid flashcard cards")?;
    let now_secs = super::super::now();
    let now_ms = now_secs.saturating_mul(1000);
    let model_id = positive_id_from_hash("prism-anki-basic-v1");
    let deck_id = positive_id_from_hash(&format!("prism-deck:{}", a.id));
    let deck_name = a.title.trim();
    let deck_name = if deck_name.is_empty() {
        "Prism Study"
    } else {
        deck_name
    };

    {
        let conn = Connection::open(&path).map_err(|e| format!("PERSISTENCE: {e}"))?;
        conn.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=OFF;")
            .map_err(|e| format!("PERSISTENCE: {e}"))?;
        conn.execute_batch(ANKI_SCHEMA)
            .map_err(|e| format!("PERSISTENCE: {e}"))?;

        let conf = json!({
            "activeDecks": [deck_id],
            "curDeck": deck_id,
            "newSpread": 0,
            "collapseTime": 1200,
            "timeLim": 0,
            "estTimes": true,
            "dueCounts": true,
            "curModel": model_id,
            "nextPos": (cards.len() as i64) + 1,
            "sortType": "noteFld",
            "sortBackwards": false,
            "addToCur": true
        });
        let model = json!({
            "id": model_id,
            "name": "Prism Basic",
            "type": 0,
            "mod": now_secs,
            "usn": 0,
            "sortf": 0,
            "did": deck_id,
            "tmpls": [{
                "name": "Card 1",
                "ord": 0,
                "qfmt": "{{Front}}",
                "afmt": "{{FrontSide}}\n\n<hr id=answer>\n\n{{Back}}",
                "bqfmt": "",
                "bafmt": "",
                "did": null,
                "bfont": "",
                "bsize": 0
            }],
            "flds": [
                {"name": "Front", "ord": 0, "sticky": false, "rtl": false, "font": "Arial", "size": 20, "media": []},
                {"name": "Back", "ord": 1, "sticky": false, "rtl": false, "font": "Arial", "size": 20, "media": []}
            ],
            "css": ".card { font-family: Arial, sans-serif; font-size: 20px; text-align: center; color: #0f172a; background-color: #ffffff; }",
            "latexPre": "\\documentclass[12pt]{article}\n\\pagestyle{empty}\n\\begin{document}\n",
            "latexPost": "\\end{document}",
            "latexsvg": false,
            "req": [[0, "all", [0]]],
            "tags": [],
            "vers": []
        });
        let models = single_entry(model_id.to_string(), model);
        let deck = json!({
            "id": deck_id,
            "name": deck_name,
            "mod": now_secs,
            "usn": 0,
            "lrnToday": [0, 0],
            "revToday": [0, 0],
            "newToday": [0, 0],
            "timeToday": [0, 0],
            "collapsed": false,
            "browserCollapsed": false,
            "desc": "",
            "dyn": 0,
            "conf": 1,
            "extendNew": 0,
            "extendRev": 0
        });
        let decks = single_entry(deck_id.to_string(), deck);
        let dconf = single_entry(
            "1".to_string(),
            json!({
                "id": 1,
                "name": "Default",
                "replayq": true,
                "lapse": {"leechFails": 8, "minInt": 1, "delays": [10.0], "leechAction": 0, "mult": 0.0},
                "rev": {"perDay": 200, "fuzz": 0.05, "ivlFct": 1.0, "maxIvl": 36500, "ease4": 1.3, "bury": true, "minSpace": 1},
                "timer": 0,
                "maxTaken": 60,
                "autoplay": true,
                "mod": 0,
                "usn": 0,
                "new": {"bury": true, "delays": [1.0, 10.0], "initialFactor": 2500, "ints": [1, 4, 7], "order": 1, "perDay": 20},
                "dyn": false
            }),
        );

        let tx = conn.unchecked_transaction().map_err(|e| format!("PERSISTENCE: {e}"))?;
        tx.execute(
            "INSERT INTO col (id,crt,mod,scm,ver,dty,usn,ls,conf,models,decks,dconf,tags)
             VALUES (1,?1,?2,?3,11,0,0,0,?4,?5,?6,?7,'{}')",
            params![
                now_secs,
                now_ms,
                now_ms,
                conf.to_string(),
                models,
                decks,
                dconf
            ],
        )
        .map_err(|e| format!("PERSISTENCE: {e}"))?;

        for (index, card) in cards.iter().enumerate() {
            let front = card["front"].as_str().ok_or("Invalid flashcard front")?;
            let back = card["back"].as_str().ok_or("Invalid flashcard back")?;
            let card_id = card["id"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("index:{index}"));
            let seed = format!("{}:{}", a.id, card_id);
            let guid = deterministic_guid(&seed);
            let nid = positive_id_from_hash(&format!("nid:{seed}"));
            let cid = positive_id_from_hash(&format!("cid:{seed}"));
            let front_html = anki_field(front);
            let back_html = anki_field(back);
            let flds = format!("{front_html}\u{1f}{back_html}");
            let csum = field_checksum(&front_html);
            tx.execute(
                "INSERT INTO notes (id,guid,mid,mod,usn,tags,flds,sfld,csum,flags,data)
                 VALUES (?1,?2,?3,?4,0,'',?5,?6,?7,0,'')",
                params![nid, guid, model_id, now_secs, flds, front.trim(), csum],
            )
            .map_err(|e| format!("PERSISTENCE: {e}"))?;
            tx.execute(
                "INSERT INTO cards (id,nid,did,ord,mod,usn,type,queue,due,ivl,factor,reps,lapses,left,odue,odid,flags,data)
                 VALUES (?1,?2,?3,0,?4,0,0,0,?5,0,0,0,0,0,0,0,0,'')",
                params![cid, nid, deck_id, now_secs, (index as i64) + 1],
            )
            .map_err(|e| format!("PERSISTENCE: {e}"))?;
        }
        tx.commit().map_err(|e| format!("PERSISTENCE: {e}"))?;
        conn.execute_batch("PRAGMA journal_mode=DELETE;")
            .map_err(|e| format!("PERSISTENCE: {e}"))?;
    }

    std::fs::read(&path).map_err(|e| format!("PERSISTENCE: {e}"))
}

/// Builds a deterministic Anki 2.1 `.apkg` package around `collection.anki2`.
pub(super) fn render(a: &Artifact) -> Result<Vec<u8>, String> {
    let collection = build_collection(a)?;
    let options =
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("collection.anki2", options)
        .map_err(|e| format!("PERSISTENCE: {e}"))?;
    writer
        .write_all(&collection)
        .map_err(|e| format!("PERSISTENCE: {e}"))?;
    writer
        .start_file("media", options)
        .map_err(|e| format!("PERSISTENCE: {e}"))?;
    writer
        .write_all(b"{}")
        .map_err(|e| format!("PERSISTENCE: {e}"))?;
    let cursor = writer.finish().map_err(|e| format!("PERSISTENCE: {e}"))?;
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_ids_and_guids_are_positive_and_stable() {
        let guid = deterministic_guid("artifact-1:card-1");
        assert_eq!(guid.len(), 10);
        assert!(guid.chars().all(|ch| ch.is_ascii_alphanumeric()));
        assert_eq!(guid, deterministic_guid("artifact-1:card-1"));
        assert_ne!(guid, deterministic_guid("artifact-1:card-2"));
        let model_id = positive_id_from_hash("prism-anki-basic-v1");
        let deck_id = positive_id_from_hash("prism-deck:artifact-1");
        assert!(model_id > 0);
        assert!(deck_id > 0);
        assert_eq!(model_id, positive_id_from_hash("prism-anki-basic-v1"));
        assert_ne!(deck_id, positive_id_from_hash("prism-deck:artifact-2"));
    }

    #[test]
    fn anki_fields_html_escape_and_convert_newlines() {
        assert_eq!(
            anki_field("<ATP> & \"energy\"\r\nNext"),
            "&lt;ATP&gt; &amp; &quot;energy&quot;<br>Next"
        );
        assert_eq!(field_checksum("&lt;ATP&gt;"), field_checksum("&lt;ATP&gt;"));
        assert!(field_checksum("&lt;ATP&gt;") >= 0);
    }
}
