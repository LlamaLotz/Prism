use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use tauri::Manager;

use super::trace::{self, TraceEdge, TraceNode, TraceRecorder};

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchQuery {
    pub text: String,
    pub mode: String,
    pub folder: Option<String>,
    pub tag: Option<String>,
    pub offset: usize,
    pub limit: usize,
    /// Client-generated retrieval-trace ID. When present, `search_knowledge`
    /// emits `retrieval-trace` events for this search.
    pub trace_id: Option<String>,
    /// Optional cancellation group: a newer search in the same group
    /// supersedes older ones (`CANCELLED: superseded`).
    pub request_group: Option<String>,
}
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub note_id: String,
    pub block_id: Option<String>,
    pub path: String,
    pub title: String,
    pub snippet: String,
    pub lexical: Option<f64>,
    pub semantic: Option<f32>,
    pub score: f64,
    /// Highest-priority match signal for this note: title, alias, tag, heading,
    /// block (anchor), content, or `None` for semantic-only hits.
    pub match_kind: Option<String>,
    /// Heading breadcrumb (`H1 > H2 > H3`) when the match is inside a heading or
    /// a headed block, otherwise `None`.
    pub heading: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPage {
    pub items: Vec<SearchHit>,
    pub degraded: Option<String>,
    pub next_offset: Option<usize>,
}

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

struct SearchGroupEntry {
    token: u64,
    cancelled: Arc<AtomicBool>,
    interrupt: rusqlite::InterruptHandle,
}

fn search_groups() -> &'static Mutex<HashMap<String, SearchGroupEntry>> {
    static GROUPS: OnceLock<Mutex<HashMap<String, SearchGroupEntry>>> = OnceLock::new();
    GROUPS.get_or_init(|| Mutex::new(HashMap::new()))
}

static SEARCH_GROUP_TOKEN: AtomicU64 = AtomicU64::new(1);

struct SearchGroupRun {
    group: String,
    token: u64,
    cancelled: Arc<AtomicBool>,
}

impl Drop for SearchGroupRun {
    fn drop(&mut self) {
        if let Ok(mut groups) = search_groups().lock() {
            if groups
                .get(&self.group)
                .is_some_and(|entry| entry.token == self.token)
            {
                groups.remove(&self.group);
            }
        }
    }
}

fn begin_search_group(conn: &Connection, query: &SearchQuery) -> Option<SearchGroupRun> {
    let group = query
        .request_group
        .as_deref()
        .map(str::trim)
        .filter(|group| !group.is_empty())?
        .to_string();
    let token = SEARCH_GROUP_TOKEN.fetch_add(1, Ordering::SeqCst);
    let cancelled = Arc::new(AtomicBool::new(false));
    let entry = SearchGroupEntry {
        token,
        cancelled: cancelled.clone(),
        interrupt: conn.get_interrupt_handle(),
    };
    if let Ok(mut groups) = search_groups().lock() {
        if let Some(old) = groups.insert(group.clone(), entry) {
            old.cancelled.store(true, Ordering::SeqCst);
            old.interrupt.interrupt();
        }
    }
    Some(SearchGroupRun {
        group,
        token,
        cancelled,
    })
}

fn is_group_cancelled(run: &Option<SearchGroupRun>) -> bool {
    run.as_ref()
        .is_some_and(|run| run.cancelled.load(Ordering::SeqCst))
}

const MAX_QUERY_TOKENS: usize = 24;
const WEIGHT_TITLE: f64 = 4.0;
const WEIGHT_ALIAS: f64 = 3.5;
const WEIGHT_TAG: f64 = 3.0;
const WEIGHT_HEADING: f64 = 2.5;
const WEIGHT_BLOCK: f64 = 2.2;
const WEIGHT_CONTENT: f64 = 1.0;

/// Sanitizes whitespace-delimited query tokens for FTS5 prefix matching.
/// Unsafe FTS operators are stripped; alphanumerics, `_`, `-` and `^` survive.
pub(crate) fn sanitize_tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .take(MAX_QUERY_TOKENS)
        .filter_map(|raw| {
            let cleaned: String = raw
                .chars()
                .filter(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '^'))
                .collect();
            cleaned
                .chars()
                .any(|ch| ch.is_alphanumeric())
                .then_some(cleaned)
        })
        .collect()
}

/// Builds a safe FTS5 prefix query: multi-character tokens become `"term"*`
/// (so `neuro` matches `neuroscience`), one-character tokens are quoted as-is.
pub(crate) fn fts_query(text: &str) -> String {
    sanitize_tokens(text)
        .iter()
        .map(|token| {
            let escaped = token.replace('"', "\"\"");
            if token.chars().count() >= 2 {
                format!("\"{escaped}\"*")
            } else {
                format!("\"{escaped}\"")
            }
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn split_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '-') {
            for lower in ch.to_lowercase() {
                current.push(lower);
            }
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn word_matches_token(word: &str, token: &str) -> bool {
    let token = token.to_lowercase();
    !token.is_empty() && word.starts_with(&token)
}

/// True when every query token prefix-matches some word in `haystack`.
fn matches_all_tokens(haystack: &str, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return false;
    }
    let words = split_words(haystack);
    tokens
        .iter()
        .all(|token| words.iter().any(|word| word_matches_token(word, token)))
}

fn token_matches_any_word(haystack: &str, token: &str) -> bool {
    let token = token.trim_start_matches('^');
    let words = split_words(haystack);
    words.iter().any(|word| word_matches_token(word, token))
}

fn excerpt_tokens(text: &str, max_tokens: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return String::new();
    }
    if words.len() <= max_tokens {
        return words.join(" ");
    }
    format!("{} …", words[..max_tokens].join(" "))
}

fn strip_heading_marks(text: &str) -> &str {
    text.trim_start_matches('#').trim()
}

fn tag_clause(column: &str, placeholder: usize) -> String {
    format!(
        " AND EXISTS(SELECT 1 FROM tags t WHERE t.note_id={column}.path AND lower(trim(ltrim(t.tag_name,'@# ')))=?{placeholder})"
    )
}

/// No stored path starts with this.
const NOWHERE: &str = "\u{1}";

/// `folder`, absolute or relative to the vault at `root` and with either
/// separator, as the start of the paths stored for the notes in it.
fn stored_folder(root: &str, folder: &str) -> String {
    let root = crate::path_util::strip_verbatim_str(root);
    let folder = crate::path_util::strip_verbatim_str(folder);
    let drive = |path: &str| path.as_bytes().get(1) == Some(&b':');
    let windows = drive(&root) || root.starts_with(r"\\");
    let separator = if windows { '\\' } else { '/' };
    let parts = |path: &str| -> Vec<String> {
        path.split(['/', '\\'])
            .filter(|part| !part.is_empty() && *part != ".")
            .map(str::to_string)
            .collect()
    };
    let mut rest = parts(&folder);
    if rest.iter().any(|part| part == "..") {
        return NOWHERE.into();
    }
    if folder.starts_with(['/', '\\']) || drive(&folder) {
        let base = parts(&root);
        let inside = rest.len() >= base.len()
            && base.iter().zip(&rest).all(|(a, b)| {
                if windows {
                    a.eq_ignore_ascii_case(b)
                } else {
                    a == b
                }
            });
        if !inside {
            return NOWHERE.into();
        }
        rest.drain(..base.len());
    }
    let mut stored = root.trim_end_matches(['/', '\\']).to_string();
    for part in rest {
        stored.push(separator);
        stored.push_str(&part);
    }
    stored.push(separator);
    stored
}

/// The folder filter of a query in the form paths are compared with; `None`
/// when there is none.
pub(crate) fn folder_prefix(
    c: &Connection,
    vault: &str,
    folder: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    let Some(folder) = folder.filter(|folder| !folder.is_empty()) else {
        return Ok(None);
    };
    let root: Option<String> = c
        .query_row(
            "SELECT root FROM knowledge_vaults WHERE id=?1",
            [vault],
            |r| r.get(0),
        )
        .optional()?;
    Ok(Some(match root {
        Some(root) => stored_folder(&root, folder),
        None => NOWHERE.into(),
    }))
}

pub(crate) fn eligible(
    c: &Connection,
    path: &str,
    vault: &str,
    q: &SearchQuery,
) -> Result<Option<(String, String)>, String> {
    let tag = q
        .tag
        .as_deref()
        .filter(|tag| !tag.trim_matches(['@', '#', ' ']).is_empty())
        .map(normalized_tag);
    let folder = folder_prefix(c, vault, q.folder.as_deref()).map_err(|e| e.to_string())?;
    let tag_sql = if tag.is_some() {
        " AND EXISTS(SELECT 1 FROM tags t WHERE t.note_id=n.path AND lower(trim(ltrim(t.tag_name,'@# ')))=?4)"
    } else {
        ""
    };
    let sql = format!(
        "SELECT n.id,n.title FROM knowledge_notes n
         WHERE n.path=?1 AND n.vault_id=?2 AND n.deleted=0
           AND (?3 IS NULL OR instr(n.path,?3)=1){tag_sql}"
    );
    let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
    let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&path, &vault, &folder];
    if let Some(tag) = &tag {
        params_vec.push(tag);
    }
    stmt.query_row(params_vec.as_slice(), |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(|e| e.to_string())
}
pub(crate) fn normalized_tag(tag: &str) -> String {
    crate::db::normalize_tag(tag)
        .map(|value| value.to_lowercase())
        .unwrap_or_default()
}

fn tag_snippet(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > 240 {
        format!("{}…", collapsed.chars().take(239).collect::<String>())
    } else {
        collapsed
    }
}

#[derive(Clone)]
struct RankedHit {
    hit: SearchHit,
    weight: f64,
    bm25: Option<f64>,
}

fn merge_hit(map: &mut HashMap<String, RankedHit>, candidate: RankedHit) {
    match map.get_mut(&candidate.hit.note_id) {
        Some(existing) => {
            if candidate.weight > existing.weight {
                *existing = candidate;
            }
        }
        None => {
            map.insert(candidate.hit.note_id.clone(), candidate);
        }
    }
}

fn make_hit(
    note_id: String,
    path: String,
    title: String,
    block_id: Option<String>,
    heading: Option<String>,
    snippet: String,
    match_kind: &str,
    weight: f64,
    lexical: Option<f64>,
) -> RankedHit {
    RankedHit {
        hit: SearchHit {
            note_id,
            block_id,
            path,
            title,
            snippet,
            lexical,
            semantic: None,
            score: 0.0,
            match_kind: Some(match_kind.to_string()),
            heading,
        },
        weight,
        bm25: None,
    }
}

fn index_exists(c: &Connection, name: &str) -> bool {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
        [name],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

fn ascii_lower(text: &str) -> String {
    text.to_ascii_lowercase()
}

fn tag_prefix_variants(token: &str) -> [String; 3] {
    let lower = ascii_lower(token);
    [lower.clone(), format!("@{lower}"), format!("#{lower}")]
}

const NAME_QUERY_LIMIT: usize = 200;
// Matching blocks are read until `FTS_BLOCK_ENOUGH` have been seen and they
// cover `FTS_BLOCK_NOTES` notes, so a query with fewer matches ranks them all
// and a common word does not rank every block of a large vault. A query the
// index answers with more matches than that reads `FTS_BLOCK_SOME`: each block
// read costs a few lookups, and either way only part of the matches is seen.
const FTS_BLOCK_ENOUGH: usize = 2_000;
const FTS_BLOCK_SOME: usize = 1_500;
const FTS_BLOCK_NOTES: usize = 100;
const FTS_BLOCK_LIMIT: usize = 120_000;
/// `bm25` reads every match of a query to weigh its words, so a query matching
/// more blocks than this is ordered by the other signals only.
const FTS_RANKED_MATCHES: i64 = 20_000;
const FTS_MATCH_COUNT_SQL: &str = "SELECT count(*) FROM
     (SELECT 1 FROM knowledge_fts f WHERE knowledge_fts MATCH ?1 LIMIT ?2)";
const FTS_META_LIMIT: usize = 200;

/// A vault with at most this many indexed rows is searched through a private
/// copy of its own rows when other vaults make the shared index much larger.
const SCOPED_FTS_MAX_ROWS: i64 = 4000;
const VAULT_FTS_ROWS_SQL: &str = "SELECT b.fts_rowid AS id FROM knowledge_notes n
     JOIN knowledge_blocks b ON b.note_id=n.id AND b.deleted=0
     WHERE n.vault_id=?1 AND n.deleted=0 AND b.fts_rowid IS NOT NULL
     UNION ALL
     SELECT m.fts_rowid FROM knowledge_notes n
     JOIN knowledge_note_meta m ON m.note_id=n.id
     WHERE n.vault_id=?1 AND n.deleted=0
     UNION ALL
     SELECT n.empty_fts_rowid FROM knowledge_notes n
     WHERE n.vault_id=?1 AND n.deleted=0 AND n.empty_fts_rowid IS NOT NULL";

fn point_for(c: &Connection, vault: &str, sql: &str) -> Result<String, String> {
    fts_sql(c, vault, sql).map(std::borrow::Cow::into_owned)
}

/// `sql`, which reads `knowledge_fts`, pointed at the index to use for `vault`.
///
/// The FTS table holds every vault and a match walks all of them, so a small
/// vault beside a huge one would pay for the huge one on each query. Its rows
/// are then copied into a temporary index on this connection and searched
/// there (ranking statistics are that vault's own).
pub(crate) fn fts_sql<'a>(
    c: &Connection,
    vault: &str,
    sql: &'a str,
) -> Result<std::borrow::Cow<'a, str>, String> {
    if !fill_scoped_fts(c, vault).map_err(|e| e.to_string())? {
        return Ok(sql.into());
    }
    Ok(point_at_scoped(sql).into())
}

fn point_at_scoped(sql: &str) -> String {
    sql.replace("FROM knowledge_fts f", "FROM temp.scoped_fts f")
        .replace("knowledge_fts MATCH", "scoped_fts MATCH")
        .replace("bm25(knowledge_fts", "bm25(scoped_fts")
}

/// Fills `temp.scoped_fts` when `vault` should be searched on its own.
fn fill_scoped_fts(c: &Connection, vault: &str) -> rusqlite::Result<bool> {
    use rusqlite::OptionalExtension;
    let shared: bool = c.query_row(
        "SELECT count(*)>1 FROM (SELECT 1 FROM knowledge_vaults LIMIT 2)",
        [],
        |r| r.get(0),
    )?;
    if !shared || !super::table_exists(c, "knowledge_note_meta") {
        return Ok(false);
    }
    let last: i64 = c
        .query_row(
            "SELECT rowid FROM knowledge_fts ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    if last <= 2 * SCOPED_FTS_MAX_ROWS {
        return Ok(false);
    }
    let rows: i64 = c.query_row(
        &format!("SELECT count(*) FROM (SELECT 1 FROM ({VAULT_FTS_ROWS_SQL}) LIMIT ?2)"),
        rusqlite::params![vault, SCOPED_FTS_MAX_ROWS + 1],
        |r| r.get(0),
    )?;
    if rows > SCOPED_FTS_MAX_ROWS {
        return Ok(false);
    }
    c.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS temp.scoped_fts
             USING fts5(block_id UNINDEXED, note_id UNINDEXED, title, text, tokenize='unicode61');
         DELETE FROM temp.scoped_fts;",
    )?;
    c.execute(
        &format!(
            "INSERT INTO temp.scoped_fts(rowid,block_id,note_id,title,text)
             SELECT f.rowid,f.block_id,f.note_id,f.title,f.text
             FROM ({VAULT_FTS_ROWS_SQL}) r CROSS JOIN knowledge_fts f ON f.rowid=r.id"
        ),
        [vault],
    )?;
    Ok(true)
}

const TITLE_PREFIX_SQL: &str = "SELECT n.id,n.path,n.title
     FROM knowledge_notes n INDEXED BY idx_knowledge_notes_vault_title_nocase
     WHERE n.vault_id=?1 AND n.deleted=0
       AND n.title COLLATE NOCASE >= ?2 AND n.title COLLATE NOCASE < ?3
       AND (?4 IS NULL OR instr(n.path,?4)=1)
       {tag_clause}
     ORDER BY n.title COLLATE NOCASE, n.id
     LIMIT ?{limit_index}";

const TITLE_PREFIX_FALLBACK_SQL: &str = "SELECT n.id,n.path,n.title
     FROM knowledge_notes n
     WHERE n.vault_id=?1 AND n.deleted=0
       AND n.title COLLATE NOCASE >= ?2 AND n.title COLLATE NOCASE < ?3
       AND (?4 IS NULL OR instr(n.path,?4)=1)
       {tag_clause}
     ORDER BY n.title COLLATE NOCASE, n.id
     LIMIT ?{limit_index}";

const ALIAS_PREFIX_SQL: &str = "SELECT n.id,n.path,n.title,a.alias
     FROM aliases a INDEXED BY idx_aliases_alias_nocase
     JOIN knowledge_notes n ON n.path=a.note_id
     WHERE a.alias COLLATE NOCASE >= ?1 AND a.alias COLLATE NOCASE < ?2
       AND n.vault_id=?3 AND n.deleted=0
       AND (?4 IS NULL OR instr(n.path,?4)=1)
       {tag_clause}
     ORDER BY a.alias COLLATE NOCASE, n.path
     LIMIT ?{limit_index}";

const TAG_PREFIX_SQL: &str = "SELECT n.id,n.path,n.title,t.tag_name
     FROM tags t INDEXED BY idx_tags_name_nocase
     JOIN knowledge_notes n ON n.path=t.note_id
     WHERE t.tag_name COLLATE NOCASE >= ?1 AND t.tag_name COLLATE NOCASE < ?2
       AND n.vault_id=?3 AND n.deleted=0
       AND (?4 IS NULL OR instr(n.path,?4)=1)
       {tag_clause}
     ORDER BY t.tag_name COLLATE NOCASE, n.path
     LIMIT ?{limit_index}";

/// Matching block rows, from the index alone: the notes and blocks they belong
/// to are read only for the rows that are used.
const FTS_BLOCK_SQL: &str = "SELECT f.rowid,f.note_id,f.block_id,bm25(knowledge_fts,0,0,3,1)
     FROM knowledge_fts f
     WHERE knowledge_fts MATCH ?1 AND f.block_id IS NOT NULL AND f.block_id!='__meta__'";

/// `FTS_BLOCK_SQL` for a filtered search or a database of several vaults, where
/// most matches may be of notes that are not wanted: those are dropped by a
/// join, which costs far less than asking for each note in turn.
const FTS_BLOCK_WANTED_SQL: &str = "SELECT f.rowid,f.note_id,f.block_id,bm25(knowledge_fts,0,0,3,1)
     FROM knowledge_fts f CROSS JOIN knowledge_notes n ON n.id=f.note_id
     WHERE knowledge_fts MATCH ?1 AND f.block_id IS NOT NULL AND f.block_id!='__meta__'
       AND n.vault_id=?2 AND n.deleted=0 AND (?3 IS NULL OR instr(n.path,?3)=1){tag_clause}";

/// The note of a matching row, when it is in the vault and passes the filters.
const ROW_FILTER_SQL: &str = "SELECT n.path,n.title FROM knowledge_notes n
     WHERE n.id=?1 AND n.vault_id=?2 AND n.deleted=0
       AND (?3 IS NULL OR instr(n.path,?3)=1){tag_clause}";

/// The blocks of the notes still being classified that are looked at: the
/// matching ones, headings and anchored blocks, in one pass over those notes.
/// Rows come in the order of the ids and, within a note, of `ordinal`.
const NOTE_BLOCKS_SQL: &str = "SELECT b.note_id,b.id,b.kind,b.anchor,b.heading_path,b.text
     FROM json_each(?1) AS ids
     CROSS JOIN knowledge_blocks b ON b.note_id=ids.value AND b.deleted=0
     WHERE b.kind='heading' OR b.anchor IS NOT NULL OR b.id IN (SELECT value FROM json_each(?2))";

/// Every row of a stretch of the index, for words too common to match through
/// it.
const WINDOW_ROWS_SQL: &str = "SELECT f.rowid,f.note_id,f.block_id,f.title,f.text,0.0
     FROM json_each(?1) AS s
     CROSS JOIN knowledge_fts f
       ON f.rowid>=json_extract(s.value,'$[0]') AND f.rowid<json_extract(s.value,'$[1]')
     LIMIT ?2";

/// The rows matching the rarer words of a query, to be checked for the common
/// ones.
const RARE_ROWS_SQL: &str = "SELECT f.rowid,f.note_id,f.block_id,f.title,f.text,
            bm25(knowledge_fts,0,0,3,1)
     FROM knowledge_fts f WHERE knowledge_fts MATCH ?1";

const META_ROW_SQL: &str =
    "SELECT EXISTS(SELECT 1 FROM knowledge_note_meta WHERE note_id=?1 AND fts_rowid=?2)";

// Metadata rows cannot be told apart inside MATCH, so the number of matches
// looked at is bounded; `CROSS JOIN` keeps the planner from starting at the
// vault's notes.
const FTS_META_SQL: &str = "SELECT m.note_id,n.path,n.title
     FROM (SELECT f.rowid AS id, f.note_id, f.block_id FROM knowledge_fts f
           WHERE knowledge_fts MATCH ?1 LIMIT 20000) x
     CROSS JOIN knowledge_note_meta m ON m.note_id=x.note_id AND m.fts_rowid=x.id
     CROSS JOIN knowledge_notes n ON n.id=m.note_id
     WHERE x.block_id='__meta__' AND n.vault_id=?2 AND n.deleted=0
       AND (?3 IS NULL OR instr(n.path,?3)=1)
       {tag_clause}
     LIMIT ?{limit_index}";

/// `FTS_META_SQL` with the metadata rows told apart by the index on their
/// rowids: the matches are then read from the full-text index alone, not one
/// stored row for each of them.
const FTS_META_ROWID_SQL: &str = "SELECT m.note_id,n.path,n.title
     FROM (SELECT f.rowid AS id FROM knowledge_fts f
           WHERE knowledge_fts MATCH ?1 LIMIT 20000) x
     CROSS JOIN knowledge_note_meta m INDEXED BY idx_knowledge_note_meta_row
       ON m.fts_rowid=x.id
     CROSS JOIN knowledge_notes n ON n.id=m.note_id
     WHERE n.vault_id=?2 AND n.deleted=0
       AND (?3 IS NULL OR instr(n.path,?3)=1)
       {tag_clause}
     LIMIT ?{limit_index}";

/// The notes whose metadata row is among the first matches of `fts`, with their
/// paths and titles.
fn meta_matches(
    c: &Connection,
    vault: &str,
    fts: &str,
    folder: Option<&str>,
    tag: Option<&str>,
) -> rusqlite::Result<Vec<(String, String, String)>> {
    let template = if index_exists(c, "idx_knowledge_note_meta_row") {
        FTS_META_ROWID_SQL
    } else {
        FTS_META_SQL
    };
    let tag_slot = tag.is_some().then_some(4usize);
    let limit_slot = if tag.is_some() { 5 } else { 4 };
    let sql = build_dynamic_sql(template, tag_slot, limit_slot);
    let sql = if fill_scoped_fts(c, vault)? {
        point_at_scoped(&sql)
    } else {
        sql
    };
    let mut stmt = c.prepare(&sql)?;
    let mut binds: Vec<&dyn rusqlite::ToSql> = vec![&fts, &vault, &folder];
    if let Some(tag) = &tag {
        binds.push(tag);
    }
    let limit = FTS_META_LIMIT as i64;
    binds.push(&limit);
    let rows = stmt
        .query_map(binds.as_slice(), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect();
    rows
}

/// Items read one after another to see whether the database comes from disk,
/// the time each may take when it does not, and the connections reading the
/// rest ahead when it does. Reading ahead needlessly costs a few
/// milliseconds, missing it up to a second.
const PROBE_ITEMS: usize = 32;
const CACHED_ITEM: std::time::Duration = std::time::Duration::from_micros(80);
const READERS: usize = 8;

/// Has the pages of `items` in the file cache before the query that needs them
/// reads them one at a time. A few, spread over the list, are read here and
/// timed: a database already in memory is left at that. Otherwise several connections read the
/// rest at once, which a disk serves far faster than one request after another.
///
/// Only the file cache is filled. `c` still reads everything it uses itself, so
/// what a search returns does not depend on this, and a reader that cannot open
/// or read the database is merely no help.
pub(crate) fn read_ahead<T: Copy + Sync>(
    c: &Connection,
    items: &[T],
    read: impl Fn(&Connection, &[T]) -> rusqlite::Result<()> + Sync,
) {
    if items.len() <= 4 * PROBE_ITEMS {
        return;
    }
    let Some(path) = c.path().filter(|path| !path.is_empty()).map(str::to_string) else {
        return;
    };
    // The first ones alone are often cached when the rest are not.
    let step = items.len() / PROBE_ITEMS;
    let sample: Vec<T> = (0..PROBE_ITEMS).map(|i| items[i * step]).collect();
    let started = std::time::Instant::now();
    if read(c, &sample).is_err()
        || (started.elapsed() < CACHED_ITEM * PROBE_ITEMS as u32 && !always_read_ahead())
    {
        return;
    }
    count_read_ahead(items.len());
    std::thread::scope(|scope| {
        for chunk in items.chunks(items.len().div_ceil(READERS)) {
            let (path, read) = (&path, &read);
            scope.spawn(move || {
                let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
                let result = Connection::open_with_flags(path, flags).and_then(|reader| {
                    reader.execute_batch("PRAGMA cache_size=-1024; PRAGMA mmap_size=134217728;")?;
                    read(&reader, chunk)
                });
                if let Err(error) = result {
                    log::debug!("search read-ahead: {error}");
                }
            });
        }
    });
}

/// The first matching rows of a query, about as many as are looked at.
const AHEAD_ROWS_SQL: &str = "SELECT f.rowid FROM knowledge_fts f
     WHERE knowledge_fts MATCH ?1 LIMIT 2500";

/// Reads the rows `rowids` of the index and the notes they belong to.
fn read_rows(c: &Connection, rowids: &[i64]) -> rusqlite::Result<()> {
    let mut row = c.prepare("SELECT f.note_id FROM knowledge_fts f WHERE f.rowid=?1")?;
    let mut note = c.prepare("SELECT path,title FROM knowledge_notes WHERE id=?1")?;
    let mut seen = HashSet::new();
    for rowid in rowids {
        let note_id: Option<String> = row.query_row([rowid], |r| r.get(0)).optional()?;
        if let Some(note_id) = note_id.filter(|id| !seen.contains(id)) {
            note.query_row([&note_id], |_| Ok(())).optional()?;
            seen.insert(note_id);
        }
    }
    Ok(())
}

/// Reads every block of the notes `ids`.
fn read_blocks(c: &Connection, ids: &[&str]) -> rusqlite::Result<()> {
    let ids = serde_json::to_string(ids).unwrap_or_default();
    let mut stmt = c.prepare(NOTE_BLOCKS_SQL)?;
    let mut rows = stmt.query(params![ids, "[]"])?;
    while rows.next()?.is_some() {}
    Ok(())
}

/// A word estimated to be in more index rows than this is "broad". Matching it
/// through the index costs as much as it has matches (`"word"*` merges all of
/// them before the first row, and `bm25` reads them all to weigh the word), so
/// rows are read from the index's own table and checked for it instead.
const BROAD_WORD_ROWS: f64 = 150_000.0;
/// ...and in at least this share of the rows, so that reading rows finds enough
/// of them quickly.
const BROAD_WORD_SHARE: f64 = 0.015;
/// A common word in no more than this many times the rows of the rarest word
/// of the query is matched by the index with it.
const INDEXED_BESIDE_RARE: f64 = 10.0;
/// Stretches of the index, and rows in each, a word's frequency is judged from.
const SAMPLE_STRETCHES: i64 = 16;
const SAMPLE_ROWS: i64 = 100;
const SAMPLE_SQL: &str = "SELECT f.title,f.text,f.note_id,f.block_id FROM knowledge_fts f
     WHERE f.rowid>=?1 AND f.rowid<?2 ORDER BY f.rowid LIMIT ?3";
/// Index rows read when every word is broad. Such words are in enough rows to
/// fill the result long before this; words that rarely meet stop here.
const BROAD_SCAN_ROWS: i64 = 100_000;
/// Rows read for names in the metadata rows: of a stretch of the index, and of
/// the matches of the rarer words.
const BROAD_META_ROWS: usize = 25_000;
/// Rows read after which a word that is in few of them settles for
/// `FTS_BLOCK_SOME` matching blocks.
const BROAD_PATIENCE_ROWS: usize = 40_000;
const RARE_META_ROWS: usize = 4_000;
/// A filtered search for common words reads the rows of the filtered notes
/// themselves when there are no more notes than this.
const FILTERED_NOTES: usize = 2_000;
/// Matching rows looked at for names in the metadata rows, as in `FTS_META_SQL`.
const FTS_META_MATCHES: usize = 20_000;

/// `BROAD_WORD_ROWS` and `BROAD_SCAN_ROWS`, which tests make small so that a
/// vault of a few thousand notes shows how a large one is read.
#[derive(Clone, Copy)]
struct Limits {
    broad_word_rows: f64,
    scan_rows: i64,
}

const LIMITS: Limits = Limits {
    broad_word_rows: BROAD_WORD_ROWS,
    scan_rows: BROAD_SCAN_ROWS,
};

#[cfg(test)]
thread_local! {
    static TEST_LIMITS: std::cell::Cell<Option<Limits>> = const { std::cell::Cell::new(None) };
    /// Index rows stepped through by the searches of this thread.
    static ROWS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FALLBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Set to read ahead however fast the first items are.
    static READ_AHEAD_ALWAYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Items the searches of this thread gave to other connections.
    static READ_AHEAD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn limits() -> Limits {
    #[cfg(test)]
    if let Some(limits) = TEST_LIMITS.with(|limits| limits.get()) {
        return limits;
    }
    LIMITS
}

/// A search whose rows did not fill the result, answered by the index instead.
fn count_fallback() {
    #[cfg(test)]
    FALLBACKS.with(|count| count.set(count.get() + 1));
}

fn always_read_ahead() -> bool {
    #[cfg(test)]
    return READ_AHEAD_ALWAYS.with(|always| always.get());
    #[cfg(not(test))]
    false
}

fn count_read_ahead(_items: usize) {
    #[cfg(test)]
    READ_AHEAD.with(|count| count.set(count.get() + _items));
}

fn count_row() {
    #[cfg(test)]
    ROWS_READ.with(|rows| rows.set(rows.get() + 1));
}

/// A word of a query, as it is indexed.
struct Word {
    text: String,
    prefix: bool,
}

/// How to find the rows matching a query that has a broad word.
struct BroadScan {
    /// The broad words, checked against each row read.
    broad: Vec<Word>,
    /// The query of the other words, when there are any.
    rare: Option<String>,
    /// The notes the filters allow, when they are few enough to read theirs.
    filtered: Option<Vec<String>>,
    /// Ranges of index rows where the sample found the words, read when there
    /// are no other words and no short list of notes.
    stretches: Vec<(i64, i64)>,
}

/// What the index's tokenizer makes of a character.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CharClass {
    /// Ends a word.
    Separator,
    /// Left out of the word it is in, as a combining accent is.
    Dropped,
    /// Part of a word, stored as this.
    Letter(char),
}

thread_local! {
    /// This thread's answers, so a character costs one lock at most per thread.
    static CHAR_CLASSES: std::cell::RefCell<HashMap<char, CharClass>> = Default::default();
}

/// The answers of every thread. Only read or written as a whole entry; never
/// held while SQL runs.
static SHARED_CHAR_CLASSES: OnceLock<RwLock<HashMap<char, CharClass>>> = OnceLock::new();

fn shared_char_classes() -> &'static RwLock<HashMap<char, CharClass>> {
    SHARED_CHAR_CLASSES.get_or_init(Default::default)
}

/// Asks the tokenizer about `ch`, once per process: a table written by hand
/// would differ from it somewhere, and each difference would lose matches.
fn char_class(c: &Connection, ch: char) -> rusqlite::Result<CharClass> {
    if ch.is_ascii() {
        return Ok(if ch.is_ascii_alphanumeric() {
            CharClass::Letter(ch.to_ascii_lowercase())
        } else {
            CharClass::Separator
        });
    }
    if let Some(class) = CHAR_CLASSES.with(|classes| classes.borrow().get(&ch).copied()) {
        return Ok(class);
    }
    let known = shared_char_classes()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&ch)
        .copied();
    if let Some(class) = known {
        CHAR_CLASSES.with(|classes| classes.borrow_mut().insert(ch, class));
        return Ok(class);
    }
    c.prepare_cached(
        "CREATE VIRTUAL TABLE IF NOT EXISTS temp.char_probe USING fts5(text, tokenize='unicode61')",
    )?
    .execute([])?;
    c.prepare_cached(
        "CREATE VIRTUAL TABLE IF NOT EXISTS temp.char_probe_words
             USING fts5vocab(temp, char_probe, instance)",
    )?
    .execute([])?;
    c.prepare_cached("DELETE FROM temp.char_probe")?.execute([])?;
    c.prepare_cached("INSERT INTO temp.char_probe(text) VALUES(?1)")?
        .execute([format!("q{ch}q")])?;
    let words: Vec<String> = c
        .prepare_cached("SELECT term FROM temp.char_probe_words ORDER BY \"offset\"")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let class = match words.as_slice() {
        [word] => word
            .chars()
            .nth(1)
            .filter(|_| word.chars().count() == 3)
            .map_or(CharClass::Dropped, CharClass::Letter),
        _ => CharClass::Separator,
    };
    shared_char_classes()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(ch, class);
    CHAR_CLASSES.with(|classes| classes.borrow_mut().insert(ch, class));
    Ok(class)
}

/// The words `text` is indexed as.
fn row_words(c: &Connection, text: &str) -> rusqlite::Result<Vec<String>> {
    let mut words = vec![String::new()];
    for ch in text.chars() {
        match char_class(c, ch)? {
            CharClass::Separator => words.push(String::new()),
            CharClass::Dropped => {}
            CharClass::Letter(letter) => {
                if let Some(word) = words.last_mut() {
                    word.push(letter);
                }
            }
        }
    }
    words.retain(|word| !word.is_empty());
    Ok(words)
}

/// True when `text` is indexed with `word`, or a word starting with it.
fn has_word(c: &Connection, text: &str, word: &Word) -> rusqlite::Result<bool> {
    let mut wanted = word.text.chars();
    let mut next = wanted.next();
    let (mut in_word, mut alike) = (false, true);
    for ch in text.chars() {
        match char_class(c, ch)? {
            CharClass::Separator => {
                if in_word && alike && next.is_none() {
                    return Ok(true);
                }
                wanted = word.text.chars();
                next = wanted.next();
                (in_word, alike) = (false, true);
            }
            CharClass::Dropped => {}
            CharClass::Letter(letter) => {
                in_word = true;
                if !alike {
                    continue;
                }
                if next == Some(letter) {
                    next = wanted.next();
                    if next.is_none() && word.prefix {
                        return Ok(true);
                    }
                } else {
                    alike = false;
                }
            }
        }
    }
    Ok(in_word && alike && next.is_none())
}

/// `None` when the index should answer the query: no word of it is broad, or
/// rows read in order would not fill the result.
fn plan_scan(
    c: &Connection,
    tokens: &[String],
    lookup: &mut NoteLookup<'_>,
    with_meta: bool,
) -> rusqlite::Result<Option<BroadScan>> {
    let ends: Option<(i64, i64)> = c
        .query_row(
            "SELECT (SELECT rowid FROM knowledge_fts ORDER BY rowid LIMIT 1),
                    (SELECT rowid FROM knowledge_fts ORDER BY rowid DESC LIMIT 1)",
            [],
            |r| Ok(r.get::<_, Option<i64>>(0)?.zip(r.get::<_, Option<i64>>(1)?)),
        )
        .optional()?
        .flatten();
    let Some((first, last)) = ends else {
        return Ok(None);
    };
    let span = last - first + 1;
    let broad_rows = limits().broad_word_rows;
    if (span as f64) <= broad_rows {
        return Ok(None);
    }
    // A token of several words is a phrase, which the index answers.
    let mut words: Vec<Option<Word>> = Vec::with_capacity(tokens.len());
    for token in tokens {
        let mut parts = row_words(c, token)?;
        words.push((parts.len() == 1).then(|| Word {
            text: parts.remove(0),
            prefix: token.chars().count() >= 2,
        }));
    }
    if words.iter().all(Option::is_none) {
        return Ok(None);
    }
    let filtered = if with_meta {
        filtered_notes(c, lookup.vault, lookup.tag, lookup.folder)?
    } else {
        None
    };
    // Whether a row of the index may belong to another vault or be filtered out.
    let scoped = lookup.tag.is_some() || lookup.folder.is_some() || several_vaults(c)?;
    let step = span / SAMPLE_STRETCHES;
    let stretch_rows = |stretch: i64| {
        let start = first + step * stretch;
        let end = if stretch + 1 == SAMPLE_STRETCHES {
            i64::MAX
        } else {
            start + step
        };
        (start, end)
    };
    // For each sampled row: its stretch, which words it has, one bit a word,
    // and whether it may be in the results.
    let mut sampled: Vec<(i64, u32, bool)> = Vec::new();
    let mut sample = c.prepare(SAMPLE_SQL)?;
    for stretch in 0..SAMPLE_STRETCHES {
        let (start, end) = stretch_rows(stretch);
        let mut rows = sample.query([start, end, SAMPLE_ROWS])?;
        while let Some(row) = rows.next()? {
            count_row();
            let title = row.get_ref(0)?.as_str()?;
            let text = row.get_ref(1)?.as_str()?;
            let mut has = 0u32;
            for (bit, word) in words.iter().enumerate() {
                if let Some(word) = word {
                    let found = has_word(c, title, word)? || has_word(c, text, word)?;
                    has |= u32::from(found) << bit;
                }
            }
            let mut usable = has != 0 && row.get_ref(3)?.as_str_or_null()?.is_some();
            if usable && scoped && filtered.is_none() {
                let note_id: String = row.get(2)?;
                usable = lookup.get(&note_id)?.is_some();
            }
            sampled.push((stretch, has, usable));
        }
    }
    let rows = sampled.len().max(1) as f64;
    let share = |mask: u32| {
        sampled.iter().filter(|(_, has, _)| has & mask == mask).count() as f64 / rows
    };
    let usable_share = |mask: u32| {
        sampled
            .iter()
            .filter(|(_, has, usable)| *usable && has & mask == mask)
            .count() as f64
            / rows
    };
    // How common a word is in the whole index is what matching it costs.
    let mut common: Vec<(usize, f64)> = words
        .iter()
        .enumerate()
        .filter(|(_, word)| word.is_some())
        .map(|(bit, _)| (bit, share(1 << bit)))
        .filter(|(_, share)| *share >= BROAD_WORD_SHARE && share * span as f64 > broad_rows)
        .collect();
    let together =
        |common: &[(usize, f64)]| common.iter().fold(0u32, |mask, (bit, _)| mask | 1 << bit);
    let scan_rows = limits().scan_rows as f64;
    // Common words that seldom meet would not fill the result from the rows
    // read: the index then finds the rows of the least common one.
    let mut others = words.len() - common.len();
    if filtered.is_none()
        && others == 0
        && common.len() > 1
        && usable_share(together(&common)) * scan_rows < FTS_BLOCK_ENOUGH as f64
    {
        common.sort_by(|a, b| b.1.total_cmp(&a.1));
        common.pop();
        others = 1;
    }
    // Beside a rare word, the rows read are the ones it is in. A word not
    // much more common than it costs the index less to intersect than it saves
    // in rows read; the most common one is still looked for in the rows.
    let rarest = words
        .iter()
        .enumerate()
        .filter(|(bit, word)| word.is_some() && !common.iter().any(|(c, _)| c == bit))
        .map(|(bit, _)| share(1 << bit).max(1.0 / rows))
        .min_by(f64::total_cmp);
    if let Some(rarest) = rarest.filter(|_| common.len() > 1) {
        common.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut kept = 0;
        common.retain(|(_, share)| {
            kept += 1;
            kept == 1 || *share > INDEXED_BESIDE_RARE * rarest
        });
        others = words.len() - common.len();
    }
    if common.is_empty() {
        return Ok(None);
    }
    // What fills the result is how common the words are among the rows of this
    // vault and these filters.
    let mut stretches = Vec::new();
    if others == 0 && filtered.is_none() {
        let mask = together(&common);
        if usable_share(mask) * scan_rows < FTS_BLOCK_SOME as f64 {
            return Ok(None);
        }
        stretches = (0..SAMPLE_STRETCHES)
            .filter(|stretch| {
                sampled
                    .iter()
                    .any(|(at, has, usable)| at == stretch && *usable && has & mask == mask)
            })
            .map(stretch_rows)
            .collect();
    }
    let mut broad = Vec::new();
    let mut rare = Vec::new();
    for (bit, (token, word)) in tokens.iter().zip(words).enumerate() {
        match word {
            Some(word) if common.iter().any(|(common, _)| *common == bit) => broad.push(word),
            _ => rare.push(fts_query(token)),
        }
    }
    debug_assert_eq!(rare.len(), others);
    Ok(Some(BroadScan {
        broad,
        rare: (!rare.is_empty()).then(|| rare.join(" AND ")),
        filtered,
        stretches,
    }))
}

fn several_vaults(c: &Connection) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT count(*)>1 FROM (SELECT 1 FROM knowledge_vaults LIMIT 2)",
        [],
        |r| r.get(0),
    )
}

/// The notes a tag or folder filter allows, when there are few of them.
fn filtered_notes(
    c: &Connection,
    vault: &str,
    tag: Option<&str>,
    folder: Option<&str>,
) -> rusqlite::Result<Option<Vec<String>>> {
    let limit = FILTERED_NOTES as i64 + 1;
    let ids: Vec<String> = match (tag, folder) {
        (Some(tag), _) if index_exists(c, "idx_tags_name_nocase") => {
            let [bare, at, hash] = tag_prefix_variants(tag);
            c.prepare(TAGGED_NOTES_SQL)?
                .query_map(params![bare, at, hash, vault, limit], |r| r.get(0))?
                .collect::<Result<_, _>>()?
        }
        (None, Some(folder)) => {
            let after = crate::vault_tree::prefix_upper_bound(folder);
            c.prepare(FOLDER_NOTES_SQL)?
                .query_map(params![vault, folder, after, limit], |r| r.get(0))?
                .collect::<Result<_, _>>()?
        }
        _ => return Ok(None),
    };
    if ids.len() > FILTERED_NOTES {
        return Ok(None);
    }
    // Blocks indexed without a pointer to their row can only be found through
    // the index.
    let list = serde_json::to_string(&ids).unwrap_or_default();
    let unlisted: bool = c.query_row(UNLISTED_ROWS_SQL, [list], |r| r.get(0))?;
    Ok((!unlisted).then_some(ids))
}

const UNLISTED_ROWS_SQL: &str = "SELECT EXISTS(SELECT 1 FROM json_each(?1) AS ids
     CROSS JOIN knowledge_blocks b ON b.note_id=ids.value AND b.deleted=0
     WHERE b.fts_rowid IS NULL)";

const TAGGED_NOTES_SQL: &str = "SELECT DISTINCT n.id
     FROM tags t INDEXED BY idx_tags_name_nocase
     CROSS JOIN knowledge_notes n ON n.path=t.note_id
     WHERE t.tag_name COLLATE NOCASE IN (?1,?2,?3) AND n.vault_id=?4 AND n.deleted=0
     LIMIT ?5";

const FOLDER_NOTES_SQL: &str = "SELECT id FROM knowledge_notes
     WHERE path>=?2 AND path<?3 AND +vault_id=?1 AND +deleted=0 LIMIT ?4";

/// Every index row of the listed notes, in index order.
const NOTE_ROWS_SQL: &str = "SELECT f.rowid,f.note_id,f.block_id,f.title,f.text,0.0
     FROM (SELECT b.fts_rowid AS id FROM json_each(?1) AS ids
           CROSS JOIN knowledge_blocks b ON b.note_id=ids.value AND b.deleted=0
           UNION ALL
           SELECT m.fts_rowid FROM json_each(?1) AS ids
           CROSS JOIN knowledge_note_meta m ON m.note_id=ids.value
           ORDER BY 1) r
     CROSS JOIN knowledge_fts f ON f.rowid=r.id";

/// Looks up each note of the matching rows once.
struct NoteLookup<'a> {
    filter: rusqlite::Statement<'a>,
    vault: &'a str,
    folder: Option<&'a str>,
    tag: Option<&'a str>,
    /// `None` for a note outside the vault or the filters.
    notes: HashMap<String, Option<(String, String)>>,
}

impl NoteLookup<'_> {
    /// The path and title of a note that belongs in the results.
    fn get(&mut self, note_id: &str) -> rusqlite::Result<Option<&(String, String)>> {
        if !self.notes.contains_key(note_id) {
            let mut binds: Vec<&dyn rusqlite::ToSql> =
                vec![&note_id, &self.vault, &self.folder];
            if let Some(tag) = &self.tag {
                binds.push(tag);
            }
            let note = self
                .filter
                .query_row(binds.as_slice(), |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            self.notes.insert(note_id.to_string(), note);
        }
        Ok(self.notes[note_id].as_ref())
    }
}

fn build_dynamic_sql(
    template: &str,
    tag_slot: Option<usize>,
    limit_slot: usize,
) -> String {
    let tag_clause = match tag_slot {
        Some(placeholder) => tag_clause("n", placeholder),
        None => String::new(),
    };
    template
        .replace("{tag_clause}", &tag_clause)
        .replace("{limit_index}", &limit_slot.to_string())
}

fn process_alias_matches(
    candidates: &mut HashMap<String, RankedHit>,
    tokens: &[String],
    rows: Vec<(String, String, String, String)>,
) {
    for (note_id, path, title, alias) in rows {
        if candidates
            .get(&note_id)
            .is_some_and(|existing| existing.weight >= WEIGHT_ALIAS)
        {
            continue;
        }
        if matches_all_tokens(&alias, tokens) {
            merge_hit(
                candidates,
                make_hit(
                    note_id,
                    path,
                    title,
                    None,
                    None,
                    alias,
                    "alias",
                    WEIGHT_ALIAS,
                    Some(WEIGHT_ALIAS),
                ),
            );
        }
    }
}

fn process_tag_matches(
    candidates: &mut HashMap<String, RankedHit>,
    tokens: &[String],
    rows: Vec<(String, String, String, String)>,
) {
    for (note_id, path, title, raw_tag) in rows {
        if candidates
            .get(&note_id)
            .is_some_and(|existing| existing.weight >= WEIGHT_TAG)
        {
            continue;
        }
        let Some(clean) = crate::db::normalize_tag(&raw_tag) else {
            continue;
        };
        if matches_all_tokens(&clean, tokens) {
            merge_hit(
                candidates,
                make_hit(
                    note_id,
                    path,
                    title,
                    None,
                    None,
                    format!("@{clean}"),
                    "tag",
                    WEIGHT_TAG,
                    Some(WEIGHT_TAG),
                ),
            );
        }
    }
}

pub fn lexical(c: &Connection, vault: &str, q: &SearchQuery) -> Result<Vec<SearchHit>, String> {
    lexical_with_cancel(c, vault, q, None)
}

pub(crate) fn lexical_with_cancel(
    c: &Connection,
    vault: &str,
    q: &SearchQuery,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<SearchHit>, String> {
    let is_cancelled =
        || cancelled.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst));
    let cancelled_error = || "CANCELLED: superseded".to_string();
    let map_err = |error: rusqlite::Error| -> String {
        if is_cancelled() {
            cancelled_error()
        } else {
            error.to_string()
        }
    };
    let tag_normalized = q
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|tag| !tag.trim_matches(['@', '#', ' ']).is_empty())
        .map(|_| normalized_tag(q.tag.as_deref().unwrap_or("")));
    let folder = folder_prefix(c, vault, q.folder.as_deref()).map_err(map_err)?;
    if q.text.trim().is_empty() {
        let Some(tag) = tag_normalized else {
            return Ok(vec![]);
        };
        if !super::table_exists(c, "tags") {
            return Ok(vec![]);
        }
        let stmt = c
            .prepare(
                "SELECT n.id,n.path,n.title,
                        COALESCE((SELECT b.text FROM knowledge_blocks b
                                  WHERE b.note_id=n.id AND b.deleted=0 AND b.kind!='heading'
                                  ORDER BY b.ordinal LIMIT 1),
                                 (SELECT b.text FROM knowledge_blocks b
                                  WHERE b.note_id=n.id AND b.deleted=0
                                  ORDER BY b.ordinal LIMIT 1),'') AS excerpt
                 FROM tags t INDEXED BY idx_tags_name_nocase
                 JOIN knowledge_notes n ON n.path=t.note_id
                 WHERE n.vault_id=?1 AND n.deleted=0
                   AND t.tag_name COLLATE NOCASE IN (?2,'@'||?2,'#'||?2)
                   AND (?3 IS NULL OR instr(n.path,?3)=1)
                 GROUP BY n.id ORDER BY n.title COLLATE NOCASE,n.id LIMIT 1000",
            );
        let mut stmt = match stmt {
            Ok(stmt) => stmt,
            Err(_) => c
                .prepare(
                    "SELECT n.id,n.path,n.title,
                            COALESCE((SELECT b.text FROM knowledge_blocks b
                                      WHERE b.note_id=n.id AND b.deleted=0 AND b.kind!='heading'
                                      ORDER BY b.ordinal LIMIT 1),
                                     (SELECT b.text FROM knowledge_blocks b
                                      WHERE b.note_id=n.id AND b.deleted=0
                                      ORDER BY b.ordinal LIMIT 1),'') AS excerpt
                     FROM tags t JOIN knowledge_notes n ON n.path=t.note_id
                     WHERE n.vault_id=?1 AND n.deleted=0
                       AND lower(trim(ltrim(t.tag_name,'@# ')))=?2
                       AND (?3 IS NULL OR instr(n.path,?3)=1)
                     GROUP BY n.id ORDER BY n.title COLLATE NOCASE,n.id LIMIT 1000",
                )
                .map_err(|e| e.to_string())?,
        };
        let rows = stmt
            .query_map(params![vault, tag, folder], |r| {
                let excerpt: String = r.get(3)?;
                Ok(SearchHit {
                    note_id: r.get(0)?,
                    block_id: None,
                    path: r.get(1)?,
                    title: r.get(2)?,
                    snippet: tag_snippet(&excerpt),
                    lexical: Some(1.0),
                    semantic: None,
                    score: 0.0,
                    match_kind: Some("tag".into()),
                    heading: None,
                })
            })
            .map_err(map_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_err)?;
        return Ok(rows);
    }
    let tokens = sanitize_tokens(&q.text);
    if tokens.is_empty() {
        return Ok(vec![]);
    }
    if tag_normalized.is_some() && !super::table_exists(c, "tags") {
        return Ok(vec![]);
    }
    if is_cancelled() {
        return Err(cancelled_error());
    }
    let mut lap = crate::engine::laps::Lap::start();
    let fts = fts_query(&q.text);
    let root: Option<String> = c
        .query_row(
            "SELECT root FROM knowledge_vaults WHERE id=?1",
            [vault],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_err)?;
    let mut candidates: HashMap<String, RankedHit> = HashMap::new();

    let wanted_title = q.text.trim().to_lowercase();
    // 1. Names first, through the title / alias / tag indexes. Every query is
    // bounded, so one-letter and very common prefixes never rank every match.
    if !tokens.is_empty() {
        let title_indexed = index_exists(c, "idx_knowledge_notes_vault_title_nocase");
        // The whole query too: a title equal to it, or starting with it, may
        // come after many titles starting with one of its words.
        let whole = ascii_lower(q.text.trim());
        let mut prefixes: Vec<String> = tokens.iter().map(|token| ascii_lower(token)).collect();
        if !prefixes.contains(&whole) {
            prefixes.push(whole);
        }
        for lower in prefixes {
            if is_cancelled() {
                return Err(cancelled_error());
            }
            let upper = crate::vault_tree::prefix_upper_bound(&lower);
            let has_tag = tag_normalized.is_some();
            let tag_slot = has_tag.then_some(5usize);
            let limit_slot = if has_tag { 6 } else { 5 };
            let template = if title_indexed {
                TITLE_PREFIX_SQL
            } else {
                TITLE_PREFIX_FALLBACK_SQL
            };
            let sql = build_dynamic_sql(template, tag_slot, limit_slot);
            let mut stmt = c.prepare(&sql).map_err(map_err)?;
            let mut binds: Vec<&dyn rusqlite::ToSql> =
                vec![&vault, &lower, &upper, &folder];
            if let Some(tag) = &tag_normalized {
                binds.push(tag);
            }
            let limit = NAME_QUERY_LIMIT as i64;
            binds.push(&limit);
            let rows = stmt
                .query_map(binds.as_slice(), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(map_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_err)?;
            for (note_id, path, title) in rows {
                if candidates
                    .get(&note_id)
                    .is_some_and(|existing| existing.weight >= WEIGHT_TITLE)
                {
                    continue;
                }
                if matches_all_tokens(&title, &tokens) {
                    let mut hit = make_hit(
                        note_id,
                        path,
                        title.clone(),
                        None,
                        None,
                        title,
                        "title",
                        WEIGHT_TITLE,
                        Some(WEIGHT_TITLE),
                    );
                    hit.bm25 = None;
                    merge_hit(&mut candidates, hit);
                }
            }
        }
    }

    lap.mark("title prefix");
    // 2. Alias names (indexed prefix query plus a bounded FTS metadata pass
    // for words inside multi-word aliases).
    if super::table_exists(c, "aliases") {
        if is_cancelled() {
            return Err(cancelled_error());
        }
        let alias_indexed = index_exists(c, "idx_aliases_alias_nocase");
        if alias_indexed {
            for token in &tokens {
                let lower = ascii_lower(token);
                let upper = crate::vault_tree::prefix_upper_bound(&lower);
                let has_tag = tag_normalized.is_some();
                let tag_slot = has_tag.then_some(5usize);
                let limit_slot = if has_tag { 6 } else { 5 };
                let sql = build_dynamic_sql(ALIAS_PREFIX_SQL, tag_slot, limit_slot);
                let mut stmt = c.prepare(&sql).map_err(map_err)?;
                let mut binds: Vec<&dyn rusqlite::ToSql> =
                    vec![&lower, &upper, &vault, &folder];
                if let Some(tag) = &tag_normalized {
                    binds.push(tag);
                }
                let limit = NAME_QUERY_LIMIT as i64;
                binds.push(&limit);
                let rows = stmt
                    .query_map(binds.as_slice(), |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    })
                    .map_err(map_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_err)?;
                process_alias_matches(&mut candidates, &tokens, rows);
            }
        } else {
            // Legacy/minimal databases without the NOCASE alias index: keep
            // correctness with the old bounded substring prefilter.
            let mut alias_filters = String::new();
            let mut alias_params: Vec<String> = Vec::new();
            for token in &tokens {
                if token.is_ascii() {
                    alias_filters.push_str(&format!(
                        " AND instr(lower(a.alias), ?{}) > 0",
                        3 + alias_params.len()
                    ));
                    alias_params.push(token.to_ascii_lowercase());
                }
            }
            let tag_placeholder = 3 + alias_params.len();
            let clause = if tag_normalized.is_some() {
                tag_clause("n", tag_placeholder)
            } else {
                String::new()
            };
            let sql = format!(
                "SELECT n.id,n.path,n.title,a.alias
                 FROM aliases a CROSS JOIN knowledge_notes n ON n.path=a.note_id
                 WHERE n.vault_id=?1 AND n.deleted=0
                   AND (?2 IS NULL OR instr(n.path,?2)=1){alias_filters}{clause}
                 ORDER BY n.id, a.alias COLLATE NOCASE LIMIT 1000"
            );
            let mut stmt = c.prepare(&sql).map_err(map_err)?;
            let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&vault, &folder];
            for token in &alias_params {
                params_vec.push(token);
            }
            if let Some(tag) = &tag_normalized {
                params_vec.push(tag);
            }
            let rows = stmt
                .query_map(params_vec.as_slice(), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(map_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_err)?;
            process_alias_matches(&mut candidates, &tokens, rows);
        }
    }

    lap.mark("alias prefix");
    // 3. Tag lookup through the tag index (with legacy fallback).
    if super::table_exists(c, "tags") {
        if is_cancelled() {
            return Err(cancelled_error());
        }
        if index_exists(c, "idx_tags_name_nocase") {
            let mut seen_tag_rows: HashSet<(String, String)> = HashSet::new();
            for token in &tokens {
                for prefix in tag_prefix_variants(token) {
                    let upper = crate::vault_tree::prefix_upper_bound(&prefix);
                    let has_tag = tag_normalized.is_some();
                    let tag_slot = has_tag.then_some(5usize);
                    let limit_slot = if has_tag { 6 } else { 5 };
                    let sql = build_dynamic_sql(TAG_PREFIX_SQL, tag_slot, limit_slot);
                    let mut stmt = c.prepare(&sql).map_err(map_err)?;
                    let mut binds: Vec<&dyn rusqlite::ToSql> =
                        vec![&prefix, &upper, &vault, &folder];
                    if let Some(tag) = &tag_normalized {
                        binds.push(tag);
                    }
                    let limit = NAME_QUERY_LIMIT as i64;
                    binds.push(&limit);
                    let rows = stmt
                        .query_map(binds.as_slice(), |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                            ))
                        })
                        .map_err(map_err)?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(map_err)?;
                    let rows: Vec<_> = rows
                        .into_iter()
                        .filter(|row| seen_tag_rows.insert((row.0.clone(), row.3.to_lowercase())))
                        .collect();
                    process_tag_matches(&mut candidates, &tokens, rows);
                }
            }
        } else {
            let mut tag_filters = String::new();
            let mut tag_params: Vec<String> = Vec::new();
            for token in &tokens {
                if token.is_ascii() {
                    tag_filters.push_str(&format!(
                        " AND instr(lower(t.tag_name), ?{}) > 0",
                        3 + tag_params.len()
                    ));
                    tag_params.push(token.to_ascii_lowercase());
                }
            }
            let tag_placeholder = 3 + tag_params.len();
            let clause = if tag_normalized.is_some() {
                tag_clause("n", tag_placeholder)
            } else {
                String::new()
            };
            let sql = format!(
                "SELECT n.id,n.path,n.title,t.tag_name
                 FROM tags t CROSS JOIN knowledge_notes n ON n.path=t.note_id
                 WHERE n.vault_id=?1 AND n.deleted=0
                   AND (?2 IS NULL OR instr(n.path,?2)=1){tag_filters}{clause}
                 ORDER BY n.id, t.tag_name COLLATE NOCASE LIMIT 1000"
            );
            let mut stmt = c.prepare(&sql).map_err(map_err)?;
            let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&vault, &folder];
            for token in &tag_params {
                params_vec.push(token);
            }
            if let Some(tag) = &tag_normalized {
                params_vec.push(tag);
            }
            let rows = stmt
                .query_map(params_vec.as_slice(), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(map_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_err)?;
            process_tag_matches(&mut candidates, &tokens, rows);
        }
    }

    lap.mark("tag prefix");
    // Rows of notes in the vault that pass the filters, by note, and the
    // matching metadata rows, when they are found by reading rows.
    let mut lookup = {
        let has_tag = tag_normalized.is_some();
        let sql = build_dynamic_sql(ROW_FILTER_SQL, has_tag.then_some(4usize), 0);
        let filter = c.prepare(&sql).map_err(map_err)?;
        NoteLookup {
            filter,
            vault,
            folder: folder.as_deref(),
            tag: tag_normalized.as_deref(),
            notes: HashMap::new(),
        }
    };
    // A query with a common word is matched by reading rows; a small vault
    // searched through its own copy of them never is.
    let with_meta = super::table_exists(c, "knowledge_note_meta");
    let mut broad = if super::table_exists(c, "knowledge_fts")
        && fts_sql(c, vault, FTS_MATCH_COUNT_SQL)? == FTS_MATCH_COUNT_SQL
    {
        if is_cancelled() {
            return Err(cancelled_error());
        }
        plan_scan(c, &tokens, &mut lookup, with_meta).map_err(map_err)?
    } else {
        None
    };
    lap.mark("plan");

    let mut blocks: HashMap<String, Vec<(f64, String)>> = HashMap::new();
    let mut named: Vec<(String, String, String)> = Vec::new();
    // Set when the rows read did not fill the result and others were left.
    let mut short = false;
    if let Some(scan) = &broad {
        let filtered = scan.filtered.as_ref().filter(|_| scan.rare.is_none());
        let meta_rows = match scan.rare {
            Some(_) => RARE_META_ROWS,
            None if filtered.is_some() => usize::MAX,
            None => BROAD_META_ROWS,
        };
        let mut stmt;
        let mut rows = match &scan.rare {
            Some(rare) => {
                stmt = c.prepare(RARE_ROWS_SQL).map_err(map_err)?;
                stmt.query([rare]).map_err(map_err)?
            }
            None => match filtered {
                Some(ids) => {
                    let ids = serde_json::to_string(ids).map_err(|e| e.to_string())?;
                    stmt = c.prepare(NOTE_ROWS_SQL).map_err(map_err)?;
                    stmt.query([ids]).map_err(map_err)?
                }
                None => {
                    let ranges =
                        serde_json::to_string(&scan.stretches).map_err(|e| e.to_string())?;
                    stmt = c.prepare(WINDOW_ROWS_SQL).map_err(map_err)?;
                    stmt.query(params![ranges, limits().scan_rows])
                        .map_err(map_err)?
                }
            },
        };
        let mut meta = c.prepare(if with_meta { META_ROW_SQL } else { "SELECT 0 WHERE ?1=?2" }).map_err(map_err)?;
        let (mut seen, mut matched, mut read) = (0usize, 0usize, 0usize);
        loop {
            let enough = if read >= BROAD_PATIENCE_ROWS {
                FTS_BLOCK_SOME
            } else {
                FTS_BLOCK_ENOUGH
            };
            let blocks_done = (seen >= enough && blocks.len() >= FTS_BLOCK_NOTES)
                || seen >= FTS_BLOCK_LIMIT;
            let names_done = !with_meta
                || named.len() >= FTS_META_LIMIT
                || matched >= FTS_META_MATCHES
                || read >= meta_rows;
            if blocks_done && names_done {
                break;
            }
            let Some(row) = rows.next().map_err(map_err)? else {
                break;
            };
            read += 1;
            count_row();
            if read % 1024 == 0 && is_cancelled() {
                return Err(cancelled_error());
            }
            let block_id = row.get_ref(2).map_err(map_err)?.as_str_or_null();
            let Some(block_id) = block_id.map_err(|e| e.to_string())? else {
                continue;
            };
            let is_meta = block_id == "__meta__";
            // Metadata rows are looked for among the first matches only.
            if (is_meta && names_done)
                || (!is_meta && blocks_done && names_done)
            {
                continue;
            }
            let title = row.get_ref(3).map_err(map_err)?.as_str().map_err(|e| e.to_string())?;
            let text = row.get_ref(4).map_err(map_err)?.as_str().map_err(|e| e.to_string())?;
            let mut all = true;
            for word in &scan.broad {
                all = has_word(c, title, word).map_err(map_err)?
                    || has_word(c, text, word).map_err(map_err)?;
                if !all {
                    break;
                }
            }
            if !all {
                continue;
            }
            matched += 1;
            let note_id: String = row.get(1).map_err(map_err)?;
            let Some((path, title)) = lookup.get(&note_id).map_err(map_err)? else {
                continue;
            };
            if is_meta {
                let rowid: i64 = row.get(0).map_err(map_err)?;
                let current: bool = meta
                    .query_row(params![note_id, rowid], |r| r.get(0))
                    .map_err(map_err)?;
                if current {
                    named.push((note_id, path.clone(), title.clone()));
                }
            } else if !blocks_done {
                seen += 1;
                blocks
                    .entry(note_id)
                    .or_default()
                    .push((row.get(5).map_err(map_err)?, block_id.to_string()));
            }
        }
        // Stretches that leave no gap, read to their end, are the whole index.
        if scan.rare.is_none() && filtered.is_none() {
            let filled = (seen >= FTS_BLOCK_SOME
                && read >= BROAD_PATIENCE_ROWS
                && blocks.len() >= FTS_BLOCK_NOTES)
                || (seen >= FTS_BLOCK_ENOUGH && blocks.len() >= FTS_BLOCK_NOTES)
                || seen >= FTS_BLOCK_LIMIT;
            let whole = scan.stretches.len() as i64 == SAMPLE_STRETCHES
                && (read as i64) < limits().scan_rows;
            short = !filled && !whole;
        }
    }
    lap.mark("broad rows");
    if short {
        count_fallback();
        blocks.clear();
        named.clear();
        broad = None;
        lap.mark("gave up");
    }

    // 4. Bounded FTS metadata pass: words inside multi-word titles/aliases,
    // tags stored with punctuation, and synthetic metadata (aliases/tags).
    if super::table_exists(c, "knowledge_fts") && super::table_exists(c, "knowledge_note_meta") {
        if is_cancelled() {
            return Err(cancelled_error());
        }
        if broad.is_none() {
            named = meta_matches(c, vault, &fts, folder.as_deref(), tag_normalized.as_deref())
                .map_err(map_err)?;
        }
        for (note_id, path, title) in named {
            if candidates
                .get(&note_id)
                .is_some_and(|existing| existing.weight >= WEIGHT_TAG)
            {
                continue;
            }
            if matches_all_tokens(&title, &tokens) {
                merge_hit(
                    &mut candidates,
                    make_hit(
                        note_id.clone(),
                        path.clone(),
                        title.clone(),
                        None,
                        None,
                        title.clone(),
                        "title",
                        WEIGHT_TITLE,
                        Some(WEIGHT_TITLE),
                    ),
                );
            }
            if super::table_exists(c, "aliases") {
                if let Ok(mut alias_stmt) = c.prepare_cached(
                    "SELECT alias FROM aliases WHERE note_id=?1 ORDER BY alias COLLATE NOCASE",
                ) {
                    let aliases: Vec<String> = alias_stmt
                        .query_map([&path], |r| r.get::<_, String>(0))
                        .map(|rows| rows.filter_map(Result::ok).collect())
                        .unwrap_or_default();
                    for alias in aliases {
                        if candidates
                            .get(&note_id)
                            .is_some_and(|existing| existing.weight >= WEIGHT_ALIAS)
                        {
                            break;
                        }
                        if matches_all_tokens(&alias, &tokens) {
                            merge_hit(
                                &mut candidates,
                                make_hit(
                                    note_id.clone(),
                                    path.clone(),
                                    title.clone(),
                                    None,
                                    None,
                                    alias,
                                    "alias",
                                    WEIGHT_ALIAS,
                                    Some(WEIGHT_ALIAS),
                                ),
                            );
                            break;
                        }
                    }
                }
            }
            if super::table_exists(c, "tags") {
                if let Ok(mut tag_stmt) = c.prepare_cached(
                    "SELECT tag_name FROM tags WHERE note_id=?1 ORDER BY tag_name COLLATE NOCASE",
                ) {
                    let tags: Vec<String> = tag_stmt
                        .query_map([&path], |r| r.get::<_, String>(0))
                        .map(|rows| rows.filter_map(Result::ok).collect())
                        .unwrap_or_default();
                    for raw_tag in tags {
                        if candidates
                            .get(&note_id)
                            .is_some_and(|existing| existing.weight >= WEIGHT_TAG)
                        {
                            break;
                        }
                        let Some(clean) = crate::db::normalize_tag(&raw_tag) else {
                            continue;
                        };
                        if matches_all_tokens(&clean, &tokens) {
                            merge_hit(
                                &mut candidates,
                                make_hit(
                                    note_id.clone(),
                                    path.clone(),
                                    title.clone(),
                                    None,
                                    None,
                                    format!("@{clean}"),
                                    "tag",
                                    WEIGHT_TAG,
                                    Some(WEIGHT_TAG),
                                ),
                            );
                            break;
                        }
                    }
                }
            }
            if !candidates
                .get(&note_id)
                .is_some_and(|existing| existing.weight >= WEIGHT_CONTENT)
            {
                let folder = root
                    .as_deref()
                    .map(|root| super::folder_segments(root, &path).join(" > "))
                    .unwrap_or_default();
                if !folder.is_empty() && matches_all_tokens(&folder, &tokens) {
                    merge_hit(
                        &mut candidates,
                        make_hit(
                            note_id,
                            path,
                            title,
                            None,
                            None,
                            folder,
                            "content",
                            WEIGHT_CONTENT,
                            Some(WEIGHT_CONTENT),
                        ),
                    );
                }
            }
        }
    }

    lap.mark("metadata");
    // 5. Bounded block FTS matches. Query without ORDER BY so SQLite stops at
    // the cap instead of ranking every matching block in a large vault.
    // Matching rows of each note that does not match by title, best picked
    // once its blocks are read.
    let mut pending: HashMap<String, (String, String, Vec<(f64, String)>)> = HashMap::new();
    if super::table_exists(c, "knowledge_fts") {
        if is_cancelled() {
            return Err(cancelled_error());
        }
        if broad.is_none() {
            let wanted_only = tag_normalized.is_some()
                || folder.is_some()
                || several_vaults(c).map_err(map_err)?;
            let template = if wanted_only {
                let tag_slot = tag_normalized.is_some().then_some(4usize);
                build_dynamic_sql(FTS_BLOCK_WANTED_SQL, tag_slot, 0)
            } else {
                FTS_BLOCK_SQL.to_string()
            };
            let mut sql = point_for(c, vault, &template)?;
            let matches: i64 = c
                .query_row(
                    &point_for(c, vault, FTS_MATCH_COUNT_SQL)?,
                    params![fts, FTS_RANKED_MATCHES + 1],
                    |r| r.get(0),
                )
                .map_err(map_err)?;
            if matches > FTS_RANKED_MATCHES {
                sql = sql
                    .replace("bm25(knowledge_fts,0,0,3,1)", "0.0")
                    .replace("bm25(scoped_fts,0,0,3,1)", "0.0");
            }
            lap.mark("match count");
            let enough = if matches > FTS_BLOCK_ENOUGH as i64 {
                FTS_BLOCK_SOME
            } else {
                FTS_BLOCK_ENOUGH
            };
            // A vault searched through its own copy of its rows is small.
            if point_for(c, vault, AHEAD_ROWS_SQL)? == AHEAD_ROWS_SQL {
                let rowids: Vec<i64> = c
                    .prepare(AHEAD_ROWS_SQL)
                    .and_then(|mut stmt| stmt.query_map([&fts], |r| r.get(0))?.collect())
                    .map_err(map_err)?;
                read_ahead(c, &rowids, read_rows);
                lap.mark("read ahead rows");
            }
            let mut stmt = c.prepare(&sql).map_err(map_err)?;
            let mut binds: Vec<&dyn rusqlite::ToSql> = vec![&fts];
            if wanted_only {
                binds.push(&vault);
                binds.push(&folder);
                if let Some(tag) = &tag_normalized {
                    binds.push(tag);
                }
            }
            let mut rows = stmt.query(binds.as_slice()).map_err(map_err)?;
            let mut seen = 0usize;
            let mut read = 0usize;
            while !(seen >= enough && blocks.len() >= FTS_BLOCK_NOTES)
                && seen < FTS_BLOCK_LIMIT
            {
                let Some(row) = rows.next().map_err(map_err)? else {
                    break;
                };
                read += 1;
                count_row();
                if read % 1024 == 0 && is_cancelled() {
                    return Err(cancelled_error());
                }
                let note_id: String = row.get(1).map_err(map_err)?;
                if lookup.get(&note_id).map_err(map_err)?.is_none() {
                    continue;
                }
                seen += 1;
                blocks
                    .entry(note_id)
                    .or_default()
                    .push((row.get(3).map_err(map_err)?, row.get(2).map_err(map_err)?));
            }
        }
        let mut notes = std::mem::take(&mut lookup.notes);
        for (note_id, mut rows) in blocks {
            let Some(Some((path, title))) = notes.remove(&note_id) else {
                continue;
            };
            rows.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            if matches_all_tokens(&title, &tokens) {
                let relevance = rows[0].0;
                let mut hit = make_hit(
                    note_id,
                    path,
                    title.clone(),
                    None,
                    None,
                    title,
                    "title",
                    WEIGHT_TITLE,
                    Some(relevance),
                );
                hit.bm25 = Some(relevance);
                merge_hit(&mut candidates, hit);
            } else {
                pending.insert(note_id, (path, title, rows));
            }
        }
    }
    lap.mark("block rows");

    // Only notes matched by words in their blocks, or not already outranked by
    // a stronger match, have their blocks read.
    let mut wanted: Vec<&str> = pending
        .keys()
        .map(String::as_str)
        .chain(
            candidates
                .iter()
                .filter(|(_, ranked)| ranked.weight < WEIGHT_HEADING)
                .map(|(note_id, _)| note_id.as_str()),
        )
        .collect();
    wanted.sort_unstable();
    wanted.dedup();
    if !wanted.is_empty() {
        if is_cancelled() {
            return Err(cancelled_error());
        }
        read_ahead(c, &wanted, read_blocks);
        lap.mark("read ahead blocks");
        let ids_json = serde_json::to_string(&wanted).map_err(|e| e.to_string())?;
        let matched: Vec<&str> = pending
            .values()
            .flat_map(|(_, _, rows)| rows.iter().map(|(_, block)| block.as_str()))
            .collect();
        let matched_json = serde_json::to_string(&matched).map_err(|e| e.to_string())?;
        struct Block {
            note_id: String,
            id: String,
            kind: String,
            anchor: Option<String>,
            heading_path: String,
            text: String,
        }
        let matched: HashSet<&str> = matched.into_iter().collect();
        let mut kept: Vec<Block> = Vec::new();
        {
            let mut stmt = c.prepare(NOTE_BLOCKS_SQL).map_err(map_err)?;
            let mut rows = stmt
                .query(params![ids_json, matched_json])
                .map_err(map_err)?;
            let mut read = 0usize;
            while let Some(row) = rows.next().map_err(map_err)? {
                read += 1;
                if read % 1024 == 0 && is_cancelled() {
                    return Err(cancelled_error());
                }
                let id: String = row.get(1).map_err(map_err)?;
                let kind: String = row.get(2).map_err(map_err)?;
                let anchor: Option<String> = row.get(3).map_err(map_err)?;
                if kind == "heading" || anchor.is_some() || matched.contains(id.as_str()) {
                    kept.push(Block {
                        note_id: row.get(0).map_err(map_err)?,
                        id,
                        kind,
                        anchor,
                        heading_path: row.get(4).map_err(map_err)?,
                        text: row.get(5).map_err(map_err)?,
                    });
                }
            }
        }

        // The best matching block of each note that does not match by title.
        let by_id: HashMap<&str, &Block> = kept
            .iter()
            .filter(|block| matched.contains(block.id.as_str()))
            .map(|block| (block.id.as_str(), block))
            .collect();
        for (note_id, (path, title, rows)) in &pending {
            let Some((relevance, block)) = rows
                .iter()
                .find_map(|(relevance, id)| Some((*relevance, *by_id.get(id.as_str())?)))
            else {
                continue;
            };
            let breadcrumb = super::heading_breadcrumb(&block.heading_path);
            let mut base = if block.kind == "heading" {
                let label = if breadcrumb.is_empty() {
                    strip_heading_marks(&block.text).to_string()
                } else {
                    breadcrumb
                };
                make_hit(
                    note_id.clone(),
                    path.clone(),
                    title.clone(),
                    Some(block.id.clone()),
                    (!label.is_empty()).then_some(label.clone()),
                    label,
                    "heading",
                    WEIGHT_HEADING,
                    Some(relevance),
                )
            } else {
                let heading = (!breadcrumb.is_empty()).then_some(breadcrumb);
                make_hit(
                    note_id.clone(),
                    path.clone(),
                    title.clone(),
                    Some(block.id.clone()),
                    heading,
                    excerpt_tokens(&block.text, 36),
                    "content",
                    WEIGHT_CONTENT,
                    Some(relevance),
                )
            };
            base.bm25 = Some(relevance);
            merge_hit(&mut candidates, base);
        }

        // Notes still below a heading match, with their paths and titles.
        let below: HashMap<String, (String, String)> = candidates
            .iter()
            .filter(|(_, ranked)| ranked.weight < WEIGHT_HEADING)
            .map(|(note_id, ranked)| {
                (note_id.clone(), (ranked.hit.path.clone(), ranked.hit.title.clone()))
            })
            .collect();

        // Heading match: heading block breadcrumb/text contains all tokens.
        for block in kept.iter().filter(|block| block.kind == "heading") {
            let Some((path, title)) = below.get(&block.note_id) else {
                continue;
            };
            let breadcrumb = super::heading_breadcrumb(&block.heading_path);
            let label = if breadcrumb.is_empty() {
                strip_heading_marks(&block.text).to_string()
            } else {
                breadcrumb
            };
            if matches_all_tokens(&label, &tokens)
                || matches_all_tokens(strip_heading_marks(&block.text), &tokens)
            {
                merge_hit(
                    &mut candidates,
                    make_hit(
                        block.note_id.clone(),
                        path.clone(),
                        title.clone(),
                        Some(block.id.clone()),
                        Some(label.clone()),
                        label,
                        "heading",
                        WEIGHT_HEADING,
                        Some(WEIGHT_HEADING),
                    ),
                );
            }
        }

        // Explicit block anchor match (`^anchor` queries and plain anchors).
        let caret_tokens: Vec<&String> =
            tokens.iter().filter(|token| token.starts_with('^')).collect();
        for block in &kept {
            let Some(anchor) = block.anchor.as_deref().filter(|a| !a.trim().is_empty()) else {
                continue;
            };
            let Some((path, title)) = below.get(&block.note_id) else {
                continue;
            };
            let anchor_matches = if caret_tokens.is_empty() {
                matches_all_tokens(anchor, &tokens)
            } else {
                let indexed = super::indexed_block_text(&block.heading_path, &block.text);
                caret_tokens.iter().all(|token| token_matches_any_word(anchor, token))
                    && tokens
                        .iter()
                        .filter(|token| !token.starts_with('^'))
                        .all(|token| {
                            token_matches_any_word(anchor, token)
                                || matches_all_tokens(&indexed, std::slice::from_ref(token))
                        })
            };
            if anchor_matches {
                let breadcrumb = super::heading_breadcrumb(&block.heading_path);
                let heading = (!breadcrumb.is_empty()).then_some(breadcrumb);
                let excerpt = excerpt_tokens(&block.text, 36);
                let snippet = if excerpt.is_empty() {
                    format!("^{anchor}")
                } else {
                    excerpt
                };
                merge_hit(
                    &mut candidates,
                    make_hit(
                        block.note_id.clone(),
                        path.clone(),
                        title.clone(),
                        Some(block.id.clone()),
                        heading,
                        snippet,
                        "block",
                        WEIGHT_BLOCK,
                        Some(WEIGHT_BLOCK),
                    ),
                );
            }
        }
    }
    lap.mark("blocks of notes");

    let mut ranked: Vec<RankedHit> = candidates.into_values().collect();
    let mut ranked: Vec<(String, RankedHit)> = ranked
        .drain(..)
        .map(|ranked| (ranked.hit.title.to_lowercase(), ranked))
        .collect();
    // Among title matches: the query itself, then titles starting with it.
    let title_rank = |title: &str, hit: &RankedHit| {
        if hit.weight < WEIGHT_TITLE || title == wanted_title {
            0
        } else if title.starts_with(&wanted_title) {
            1
        } else {
            2
        }
    };
    ranked.sort_by(|(x_title, a), (y_title, b)| {
        b.weight
            .total_cmp(&a.weight)
            .then_with(|| title_rank(x_title, a).cmp(&title_rank(y_title, b)))
            .then_with(|| match (a.bm25, b.bm25) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Greater,
                (None, Some(_)) => std::cmp::Ordering::Less,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| x_title.cmp(y_title))
            .then_with(|| a.hit.note_id.cmp(&b.hit.note_id))
    });
    ranked.truncate(1000);
    lap.mark("sort");
    Ok(ranked
        .into_iter()
        .map(|(_, ranked)| {
            let mut hit = ranked.hit;
            if hit.lexical.is_none() {
                hit.lexical = Some(ranked.weight);
            }
            hit
        })
        .collect())
}
pub fn fuse(lex: Vec<SearchHit>, sem: Vec<SearchHit>) -> Vec<SearchHit> {
    let mut items: HashMap<String, SearchHit> = HashMap::new();
    for list in [lex, sem] {
        let mut seen = std::collections::HashSet::new();
        let mut rank = 0;
        for mut hit in list {
            if !seen.insert(hit.note_id.clone()) {
                continue;
            }
            rank += 1;
            let contribution = 1.0 / (60.0 + rank as f64);
            if let Some(old) = items.get_mut(&hit.note_id) {
                old.score += contribution;
                if hit.semantic.is_some() {
                    old.semantic = hit.semantic;
                }
            } else {
                hit.score = contribution;
                items.insert(hit.note_id.clone(), hit);
            }
        }
    }
    let mut out: Vec<_> = items.into_values().collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.note_id.cmp(&b.note_id)));
    out
}
/// Real-note retrieval-trace anchor: active note first, then top fused hit,
/// then top lexical/semantic hit. Never returns a synthetic `query:` ID.
pub(crate) fn trace_anchor_from_hits(
    active: Option<&str>,
    items: &[SearchHit],
    lex: &[SearchHit],
    sem: &[SearchHit],
) -> Option<String> {
    active
        .filter(|path| !path.trim().is_empty())
        .map(str::to_string)
        .or_else(|| items.first().map(|hit| hit.path.clone()))
        .or_else(|| lex.first().map(|hit| hit.path.clone()))
        .or_else(|| sem.first().map(|hit| hit.path.clone()))
        .filter(|path| !path.is_empty() && !path.starts_with("query:"))
}

#[tauri::command]
pub async fn search_knowledge(
    app: tauri::AppHandle,
    query: SearchQuery,
) -> Result<SearchPage, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = super::current(&app)?;
        let c = crate::db::read_db(&app)?;
        if !["", "lexical", "semantic", "hybrid"].contains(&query.mode.as_str()) {
            return Err("Unsupported search mode".into());
        }
        let run = begin_search_group(&c, &query);
        let lex_result = lexical_with_cancel(
            &c,
            &scope.vault_id,
            &query,
            run.as_ref().map(|run| run.cancelled.as_ref()),
        );
        if is_group_cancelled(&run) {
            return Err("CANCELLED: superseded".into());
        }
        let lex = lex_result?;
        let mut sem = vec![];
        let mut degraded = None;
        if !query.text.trim().is_empty()
            && (query.mode == "semantic" || query.mode == "hybrid")
        {
            // Search never initializes or downloads a model. Existing background loading is separate.
            let state = app.state::<crate::AppState>();
            let engine = state
                .embeddings
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .cloned();
            if let Some(engine) = engine {
                // The engine takes its own turn at the model, ahead of
                // background work, and gives up with the search.
                match engine.search_text_cancellable(
                    &query.text,
                    1000,
                    run.as_ref().map(|run| run.cancelled.as_ref()),
                ) {
                    Ok(matches) => {
                        for m in matches {
                            if let Some((id, title)) =
                                eligible(&c, &m.note_id, &scope.vault_id, &query)?
                            {
                                sem.push(SearchHit {
                                    note_id: id,
                                    block_id: None,
                                    path: m.note_id,
                                    title,
                                    snippet: String::new(),
                                    lexical: None,
                                    semantic: Some(m.score),
                                    score: 0.0,
                                    match_kind: None,
                                    heading: None,
                                });
                            }
                        }
                    }
                    Err(_) => {
                        degraded =
                            Some("Semantic inference unavailable; showing lexical results".into())
                    }
                }
            } else {
                degraded = Some("Local embeddings are not loaded; showing lexical results".into());
            }
        }
        if is_group_cancelled(&run) {
            return Err("CANCELLED: superseded".into());
        }
        let items = if query.mode == "semantic"
            && degraded.is_none()
            && !query.text.trim().is_empty()
        {
            fuse(vec![], sem.clone())
        } else {
            fuse(lex.clone(), sem.clone())
        };

        // Anchor the trace to a real note path (the top seed/match note)
        // instead of a synthetic `query:<traceId>` node whenever results exist.
        let trace_id = query.trace_id.clone();
        let anchor = trace_anchor_from_hits(None, &items, &lex, &sem);
        let mut trace = trace_id
            .clone()
            .map(|id| TraceRecorder::new(id, Some(app.clone())));
        if trace.is_some() {
            let anchor_title = anchor
                .as_ref()
                .and_then(|path| {
                    items
                        .iter()
                        .chain(lex.iter())
                        .chain(sem.iter())
                        .find(|h| &h.path == path)
                        .map(|h| h.title.clone())
                })
                .unwrap_or_else(|| anchor.clone().unwrap_or_default());
            let query_nodes = match &anchor {
                Some(path) => vec![trace::note_node(path, &anchor_title, None, "selected")],
                None => trace_id
                    .as_ref()
                    .map(|id| vec![trace::query_node(id, &query.text)])
                    .unwrap_or_default(),
            };
            trace::emit_step(
                &mut trace,
                "query",
                "note",
                anchor.clone(),
                query_nodes,
                vec![],
                None,
                None,
                Some("Reading query"),
                false,
                None,
            );
            let lex_nodes: Vec<TraceNode> = lex
                .iter()
                .take(trace::MAX_TRACE_NODES)
                .map(|h| {
                    trace::note_node(&h.path, &h.title, h.lexical.map(|v| v as f32), "lexical")
                })
                .collect();
            let lex_edges: Vec<TraceEdge> = lex
                .iter()
                .take(trace::MAX_TRACE_NODES)
                .filter(|h| anchor.as_deref() != Some(h.path.as_str()))
                .filter_map(|h| {
                    anchor.as_ref().map(|source| {
                        trace::edge(source, &h.path, "lexical", h.lexical.map(|v| v as f32))
                    })
                })
                .collect();
            let counts = BTreeMap::from([("lexical".to_string(), lex.len())]);
            trace::emit_step(
                &mut trace,
                "lexical",
                "note",
                anchor.clone(),
                lex_nodes,
                lex_edges,
                None,
                Some(counts),
                Some("Scanning notes"),
                false,
                None,
            );
            let sem_nodes: Vec<TraceNode> = sem
                .iter()
                .take(trace::MAX_TRACE_NODES)
                .map(|h| trace::note_node(&h.path, &h.title, h.semantic, "semantic"))
                .collect();
            let sem_edges: Vec<TraceEdge> = sem
                .iter()
                .take(trace::MAX_TRACE_NODES)
                .filter(|h| anchor.as_deref() != Some(h.path.as_str()))
                .filter_map(|h| {
                    anchor
                        .as_ref()
                        .map(|source| trace::edge(source, &h.path, "semantic", h.semantic))
                })
                .collect();
            let sem_counts = BTreeMap::from([("semantic".to_string(), sem.len())]);
            trace::emit_step(
                &mut trace,
                "semantic",
                "note",
                anchor.clone(),
                sem_nodes,
                sem_edges,
                None,
                Some(sem_counts),
                Some("Matching meaning"),
                false,
                None,
            );
            let ranked_limit = 12;
            let rank_nodes: Vec<TraceNode> = items
                .iter()
                .take(trace::MAX_TRACE_NODES)
                .enumerate()
                .map(|(rank, h)| {
                    let reason = if rank >= ranked_limit {
                        "pruned"
                    } else if h.semantic.is_some() {
                        "semantic"
                    } else {
                        "lexical"
                    };
                    trace::note_node(
                        &h.path,
                        &h.title,
                        h.semantic.or(Some(h.score as f32)),
                        reason,
                    )
                })
                .collect();
            let rank_counts = BTreeMap::from([
                ("candidates".to_string(), items.len()),
                ("ranked".to_string(), items.len().min(ranked_limit)),
                (
                    "pruned".to_string(),
                    items
                        .len()
                        .saturating_sub(ranked_limit)
                        .min(trace::MAX_TRACE_NODES.saturating_sub(ranked_limit)),
                ),
            ]);
            trace::emit_step(
                &mut trace,
                "rank",
                "note",
                anchor.clone(),
                rank_nodes,
                vec![],
                None,
                Some(rank_counts),
                Some("Ranking evidence"),
                false,
                None,
            );
        }
        let start = query.offset.min(1000);
        let limit = if query.limit == 0 {
            50
        } else {
            query.limit.min(100)
        };
        let next = (items.len() > start + limit).then_some(start + limit);
        let page_items: Vec<SearchHit> = items.into_iter().skip(start).take(limit).collect();
        if trace.is_some() {
            let mut nodes = Vec::new();
            let mut selected = Vec::new();
            for h in page_items.iter().take(trace::MAX_TRACE_NODES) {
                let score = h.semantic.or(Some(h.score as f32));
                let node = match h.block_id.as_ref() {
                    Some(block_id) => {
                        trace::block_node(&h.path, block_id, &h.title, vec![], score, "selected")
                    }
                    None => trace::note_node(&h.path, &h.title, score, "selected"),
                };
                selected.push(node.id.clone());
                nodes.push(node);
            }
            let level = if nodes.iter().any(|n| n.kind == "block") {
                "block"
            } else {
                "note"
            };
            let counts = BTreeMap::from([("selected".to_string(), page_items.len())]);
            trace::emit_step(
                &mut trace,
                "select",
                level,
                anchor.clone(),
                nodes,
                vec![],
                Some(selected),
                Some(counts),
                Some("Found results"),
                false,
                None,
            );
            trace::emit_step(
                &mut trace,
                "done",
                level,
                anchor,
                vec![],
                vec![],
                None,
                None,
                Some("Trace complete"),
                true,
                None,
            );
        }
        Ok(SearchPage {
            items: page_items,
            degraded,
            next_offset: next,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct RelationQuery {
    pub note_id: Option<String>,
    pub kinds: Vec<String>,
    pub offset: usize,
    pub limit: usize,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Relation {
    pub source: String,
    pub target: String,
    pub relation_type: String,
    pub source_block: Option<String>,
    pub target_block: Option<String>,
    pub target_anchor: Option<String>,
    pub timestamp: i64,
    pub confidence: f32,
    pub origin: String,
}
#[tauri::command]
pub async fn get_relations(
    app: tauri::AppHandle,
    query: RelationQuery,
) -> Result<Vec<Relation>, String> {
    crate::offload::read(move || get_relations_blocking(app, query)).await
}

fn get_relations_blocking(
    app: tauri::AppHandle,
    query: RelationQuery,
) -> Result<Vec<Relation>, String> {
    crate::resolver::start_edge_maintenance(&app);
    let scope = super::current(&app)?;
    let c = crate::db::read_db(&app)?;
    let include_semantic = query.kinds.iter().any(|kind| kind == "semantic");
    if !include_semantic {
        return relations(&c, &scope.vault_id, &query);
    }
    let note = query
        .note_id
        .as_ref()
        .ok_or("Semantic relations require a source note")?;
    let (id,path):(String,String)=c.query_row("SELECT id,path FROM knowledge_notes WHERE vault_id=?1 AND (id=?2 OR path=?2) AND deleted=0",params![scope.vault_id,note],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|_|"Source note is unavailable")?;
    let persisted = RelationQuery {
        note_id: Some(id.clone()),
        kinds: query.kinds.clone(),
        offset: 0,
        limit: 500,
    };
    let mut output = relations(&c, &scope.vault_id, &persisted)?;
    let runtime = app.state::<super::KnowledgeRuntime>();
    let engine = runtime
        .embeddings
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .cloned()
        .ok_or("Semantic relations are unavailable until the local embedding model is loaded")?;
    for hit in engine.find_related(&c, &path, 100)? {
        let target: Option<String> = c
            .query_row(
                "SELECT id FROM knowledge_notes WHERE path=?1 AND vault_id=?2 AND deleted=0",
                params![hit.note_id, scope.vault_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(target) = target {
            output.push(Relation {
                source: id.clone(),
                target,
                relation_type: "semantic".into(),
                source_block: None,
                target_block: None,
                target_anchor: None,
                timestamp: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() as i64,
                confidence: hit.score,
                origin: "semantic-engine".into(),
            });
        }
    }
    output.sort_by(|a, b| (&a.relation_type, &a.target).cmp(&(&b.relation_type, &b.target)));
    Ok(output
        .into_iter()
        .skip(query.offset.min(500))
        .take(if query.limit == 0 {
            100
        } else {
            query.limit.min(500)
        })
        .collect())
}

/// Outgoing links of the sources in `scope` (all of the vault when `None`).
fn relation_edge_rows(
    c: &Connection,
    vault: &str,
    scope: Option<&[String]>,
) -> Result<Vec<(String, String, String, Option<String>, String, i64)>, String> {
    let (from, filter) = match scope {
        Some(_) => (
            "FROM json_each(?2) s CROSS JOIN knowledge_edges l ON l.source=s.value
             CROSS JOIN knowledge_notes n ON n.id=l.source",
            "",
        ),
        None => ("FROM knowledge_edges l JOIN knowledge_notes n ON n.id=l.source", " AND ?2 IS NULL"),
    };
    let sql = format!(
        "SELECT n.id,n.path,l.target_ref,l.target_anchor,l.source_block,n.updated_at {from}
         WHERE n.vault_id=?1 AND n.deleted=0{filter} ORDER BY n.id,l.target_ref"
    );
    let ids = scope
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![vault, ids], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

pub fn relations(c: &Connection, vault: &str, q: &RelationQuery) -> Result<Vec<Relation>, String> {
    // A request for one note only needs that note's links and its backlinks.
    let note: Option<(String, String, String)> = match q.note_id.as_deref() {
        Some(note) => c
            .query_row(
                "SELECT id,path,title FROM knowledge_notes WHERE vault_id=?1 AND (id=?2 OR path=?2)",
                params![vault, note],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?,
        None => None,
    };
    let scope: Option<Vec<String>> = match &note {
        Some((id, path, title)) => {
            let root: String = c
                .query_row("SELECT root FROM knowledge_vaults WHERE id=?1", [vault], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            let aliases = crate::resolver::aliases_for_note(c, path, id);
            let mut ids = vec![id.clone()];
            for (source, _, _) in crate::resolver::incoming_explicit_edges(
                c,
                vault,
                std::path::Path::new(&root),
                path,
                title,
                &aliases,
                None,
            )? {
                ids.extend(
                    c.query_row(
                        "SELECT id FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0",
                        params![vault, source],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?,
                );
            }
            Some(ids)
        }
        None => None,
    };
    let rows = relation_edge_rows(c, vault, scope.as_deref())?;
    let requested = if let Some(ref note) = q.note_id {
        c.query_row(
            "SELECT id FROM knowledge_notes WHERE vault_id=?1 AND (id=?2 OR path=?2)",
            params![vault, note],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .or_else(|| Some(note.clone()))
    } else {
        None
    };
    let mut out = vec![];
    for (id, path, name, anchor, source_block, timestamp) in rows {
        let targets: Vec<String> = {
            let mut st=c.prepare("SELECT id FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 AND (path=?2 OR title=?2 COLLATE NOCASE OR path IN (SELECT note_id FROM aliases WHERE alias=?2)) ORDER BY id LIMIT 2").map_err(|e|e.to_string())?;
            let v = st
                .query_map(params![vault, name], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?;
            v
        };
        let target = if targets.len() == 1 {
            targets[0].clone()
        } else {
            format!("unresolved:{name}")
        };
        if requested
            .as_ref()
            .is_some_and(|n| n != &id && n != &path && n != &target)
        {
            continue;
        }
        let target_block = if let Some(ref anchor) = anchor {
            let mut st=c.prepare("SELECT id FROM knowledge_blocks WHERE note_id=?1 AND anchor=?2 AND deleted=0 LIMIT 2").map_err(|e|e.to_string())?;
            let ids = st
                .query_map(params![target, anchor], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            if ids.len() == 1 {
                Some(ids[0].clone())
            } else {
                None
            }
        } else {
            None
        };
        out.push(Relation {
            source: id,
            target,
            relation_type: if anchor.is_some() { "block" } else { "wiki" }.into(),
            source_block: Some(source_block),
            target_block,
            target_anchor: anchor,
            timestamp,
            confidence: 1.0,
            origin: "indexer".into(),
        });
    }
    let own = note.as_ref().map(|(_, path, _)| path.as_str());
    for (kind,sql) in [("tag","SELECT n.id,t.tag_name,n.path FROM tags t JOIN knowledge_notes n ON n.path=t.note_id WHERE n.vault_id=?1 AND n.deleted=0"),("folder","SELECT id,path,path FROM knowledge_notes WHERE vault_id=?1 AND deleted=0")] {
 let sql = match own { Some(_) => format!("{} AND {}path=?2", sql, if kind=="tag" {"n."} else {""}), None => format!("{sql} AND ?2 IS NULL") };
 let mut st=c.prepare(&sql).map_err(|e|e.to_string())?;let rows=st.query_map(params![vault, own],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).map_err(|e|e.to_string())?;
 for row in rows{let (source,value,path)=row.map_err(|e|e.to_string())?;if q.note_id.as_ref().is_some_and(|n|n!=&source&&n!=&path){continue;}
 let target=if kind=="folder" {format!("folder:{}",std::path::Path::new(&value).parent().unwrap_or(std::path::Path::new("")).display())}else{format!("tag:{value}")};out.push(Relation{source,target,relation_type:kind.into(),source_block:None,target_block:None,target_anchor:None,timestamp:0,confidence:1.0,origin:"indexer".into()});}
 }
    out.retain(|r| q.kinds.is_empty() || q.kinds.contains(&r.relation_type));
    out.sort_by(|a, b| {
        (&a.source, &a.relation_type, &a.target).cmp(&(&b.source, &b.relation_type, &b.target))
    });
    Ok(out
        .into_iter()
        .skip(q.offset.min(10000))
        .take(if q.limit == 0 { 100 } else { q.limit.min(500) })
        .collect())
}
/// Matching rows `keyword_candidates` will rank. Each ranked row costs two
/// random reads, and the rarest words are the ones that mark related notes.
const RELATED_MATCHES: i64 = 2_000;

/// Every match and its rank, from the index alone.
const RANKED_ROWS_SQL: &str = "SELECT f.rowid, bm25(knowledge_fts,0,0,3,1)
     FROM knowledge_fts f WHERE knowledge_fts MATCH ?1";

/// The note of one matching row, when it is in the vault being searched.
const ROW_NOTE_SQL: &str = "SELECT n.path
     FROM knowledge_fts f CROSS JOIN knowledge_notes n ON n.id=f.note_id
     WHERE f.rowid=?1 AND n.vault_id=?2 AND n.deleted=0 AND n.path!=?3";

/// The best `limit` notes among the matches of `query`, which must be few
/// enough to rank them all. Rows are ranked first and their notes read in rank
/// order, so only as many rows are fetched as it takes to name `limit` notes.
/// Among equal ranks the older row wins.
fn ranked_notes(
    c: &Connection,
    scoped: bool,
    query: &str,
    vault: &str,
    exclude: &str,
    limit: usize,
) -> rusqlite::Result<Vec<(String, f64)>> {
    let aim = |sql: &'static str| {
        if scoped {
            point_at_scoped(sql)
        } else {
            sql.to_string()
        }
    };
    let mut rows = c
        .prepare_cached(&aim(RANKED_ROWS_SQL))?
        .query_map([query], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    let mut note = c.prepare_cached(&aim(ROW_NOTE_SQL))?;
    let mut seen = HashSet::new();
    let mut hits: Vec<(String, f64)> = Vec::new();
    for (row, score) in rows {
        if seen.len() >= limit {
            break;
        }
        let path = note
            .query_row(params![row, vault, exclude], |r| r.get::<_, String>(0))
            .optional()?;
        if let Some(path) = path {
            seen.insert(path.clone());
            hits.push((path, score));
        }
    }
    Ok(hits)
}

/// Notes of `vault` sharing words with `terms`, best first, for relatedness.
///
/// `bm25` reads every match of the words it weighs, so the rarest words are
/// taken while their matches stay within `RELATED_MATCHES`: a word left out
/// is common enough to say little. When even the rarest is more common than
/// that, the first matches are returned unranked.
pub(crate) fn keyword_candidates(
    c: &Connection,
    vault: &str,
    terms: &[String],
    exclude: &str,
    limit: usize,
) -> Result<Vec<String>, String> {
    let phrases: Vec<String> = terms
        .iter()
        .map(|term| term.trim())
        .filter(|term| term.chars().any(char::is_alphanumeric))
        .take(16)
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect();
    if phrases.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let error = |e: rusqlite::Error| e.to_string();
    let mut sql = fts_sql(c, vault, MENTION_CANDIDATES_SQL)?.into_owned();
    // The temporary index is filled once, above.
    let scoped = sql != MENTION_CANDIDATES_SQL;
    let count_sql = if scoped {
        point_at_scoped(FTS_MATCH_COUNT_SQL)
    } else {
        FTS_MATCH_COUNT_SQL.to_string()
    };
    let mut lap = crate::engine::laps::Lap::start();
    let mut count = c.prepare(&count_sql).map_err(error)?;
    let mut counted = Vec::with_capacity(phrases.len());
    for phrase in &phrases {
        let matches: i64 = count
            .query_row(params![phrase, RELATED_MATCHES + 1], |r| r.get(0))
            .map_err(error)?;
        if matches > 0 {
            counted.push((matches, phrase.as_str()));
        }
    }
    counted.sort_unstable();
    let mut total = 0;
    let rare: Vec<&str> = counted
        .iter()
        .take_while(|(matches, _)| {
            total += matches;
            total <= RELATED_MATCHES
        })
        .map(|(_, phrase)| *phrase)
        .collect();
    lap.mark("keyword counts");
    let mut hits = if rare.is_empty() {
        // Too common to rank: stop at enough rows.
        sql = sql
            .replace("bm25(knowledge_fts,0,0,3,1)", "0.0")
            .replace("bm25(scoped_fts,0,0,3,1)", "0.0");
        let rows = limit.saturating_mul(16) as i64;
        let mut stmt = c.prepare(&sql).map_err(error)?;
        let found = stmt
            .query_map(
                params![phrases.join(" OR "), vault, exclude, rows],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
            )
            .map_err(error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(error)?;
        found
    } else {
        ranked_notes(c, scoped, &rare.join(" OR "), vault, exclude, limit).map_err(error)?
    };
    lap.mark("keyword rows");
    hits.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let mut seen = HashSet::new();
    Ok(hits
        .into_iter()
        .filter(|(path, _)| seen.insert(path.clone()))
        .take(limit)
        .map(|(path, _)| path)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fts_escapes_syntax_and_emits_prefix_terms() {
        assert_eq!(fts_query("OR x:y"), "\"OR\"* AND \"xy\"*");
        assert_eq!(fts_query("a neuro"), "\"a\" AND \"neuro\"*");
        assert_eq!(fts_query("!!! ^"), "");
    }
    #[test]
    fn fusion_rewards_agreement() {
        fn hit(id: &str) -> SearchHit {
            SearchHit {
                note_id: id.into(),
                block_id: None,
                path: id.into(),
                title: id.into(),
                snippet: String::new(),
                lexical: None,
                semantic: None,
                score: 0.0,
                match_kind: None,
                heading: None,
            }
        }
        let r = fuse(vec![hit("a"), hit("b")], vec![hit("b")]);
        assert_eq!(r[0].note_id, "b");
    }
}

/// Compatibility projection consumed by both existing graph renderers.
#[allow(dead_code)]
pub fn graph(c: &Connection, vault: &str) -> Result<crate::db::GraphPayload, String> {
    let root: Option<String> = c
        .query_row(
            "SELECT root FROM knowledge_vaults WHERE id=?1",
            [vault],
            |r| r.get(0),
        )
        .ok();
    let root_path = root.as_deref().map(std::path::Path::new);
    crate::db::get_graph_for_vault(c, vault, root_path, None)
}
/// Block rows ranked for unlinked mentions; a title that appears everywhere
/// must not rank every block in the vault.
const MENTION_CANDIDATE_ROWS: i64 = 400;
const MENTION_CANDIDATES_SQL: &str = "SELECT n.path, bm25(knowledge_fts,0,0,3,1)
     FROM knowledge_fts f CROSS JOIN knowledge_notes n ON n.id=f.note_id
     WHERE knowledge_fts MATCH ?1 AND n.vault_id=?2 AND n.deleted=0 AND n.path!=?3
     LIMIT ?4";

/// Best-ranked notes mentioning any of `terms` as a phrase.
fn mention_candidates(
    c: &Connection,
    vault: &str,
    terms: &[String],
    exclude: &str,
    limit: usize,
) -> Result<Vec<String>, String> {
    let query = terms
        .iter()
        .filter(|term| term.chars().any(char::is_alphanumeric))
        .map(|term| format!("\"{}\"", term.trim().replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR ");
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let mut sql = fts_sql(c, vault, MENTION_CANDIDATES_SQL)?.into_owned();
    // `bm25` reads every match of the terms, so a title that is all over a
    // large vault is not ranked.
    let count = if sql == MENTION_CANDIDATES_SQL {
        FTS_MATCH_COUNT_SQL.to_string()
    } else {
        point_at_scoped(FTS_MATCH_COUNT_SQL)
    };
    let matches: i64 = c
        .query_row(&count, params![query, FTS_RANKED_MATCHES + 1], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if matches > FTS_RANKED_MATCHES {
        sql = sql
            .replace("bm25(knowledge_fts,0,0,3,1)", "0.0")
            .replace("bm25(scoped_fts,0,0,3,1)", "0.0");
    }
    let mut stmt = c
        .prepare_cached(&sql)
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query_map(
            params![query, vault, exclude, MENTION_CANDIDATE_ROWS],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
        )
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    rows.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let mut seen = HashSet::new();
    Ok(rows
        .into_iter()
        .filter(|(path, _)| seen.insert(path.clone()))
        .take(limit)
        .map(|(path, _)| path)
        .collect())
}

pub fn backlinks(
    c: &Connection,
    vault: &str,
    path: &str,
) -> Result<Vec<crate::db::BacklinkInfo>, String> {
    // 1. Explicit incoming links: look up `knowledge_edge_targets.target_key`
    // first (indexed), then verify each candidate with the resolver so
    // duplicate titles, folder refs and aliases resolve canonically.
    let mut lap = crate::engine::laps::Lap::start();
    let mut out: Vec<crate::db::BacklinkInfo> = Vec::new();
    let root_text: Option<String> = c
        .query_row(
            "SELECT root FROM knowledge_vaults WHERE id=?1",
            [vault],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let target_row: Option<(String, String, String)> = c
        .query_row(
            "SELECT id, path, title FROM knowledge_notes
             WHERE vault_id=?1 AND deleted=0 AND (path=?2 OR id=?2) LIMIT 1",
            params![vault, path],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let mut resolved_via_targets = false;
    if let (Some(root_text), Some((target_id, target_path, target_title))) =
        (root_text.as_deref(), target_row.as_ref())
    {
        let root = std::path::Path::new(root_text);
        let mut aliases: Vec<String> = Vec::new();
        if super::table_exists(c, "aliases") {
            if let Ok(mut stmt) = c.prepare(
                "SELECT alias FROM aliases
                 WHERE (note_id=?1 OR note_id=?2) AND alias IS NOT NULL AND trim(alias)!=''",
            ) {
                if let Ok(rows) =
                    stmt.query_map(params![target_path, target_id], |r| r.get::<_, String>(0))
                {
                    for alias in rows.flatten() {
                        aliases.push(alias);
                    }
                }
            }
        }
        let rows = crate::resolver::incoming_explicit_edges(
            c,
            vault,
            root,
            target_path,
            target_title,
            &aliases,
            None,
        )?;
        lap.mark("explicit edges");
        resolved_via_targets = true;
        // One row for each source.
        for (source_path, source_title, start_line) in rows {
            out.push(crate::db::BacklinkInfo {
                source_path,
                source_title,
                start_line,
                end_line: start_line,
                matched_text: None,
            });
        }
        out.sort_by(|a, b| a.source_path.cmp(&b.source_path));
    }
    if !resolved_via_targets {
        let mut stmt=c.prepare("SELECT DISTINCT n.path,n.title,e.start_line FROM knowledge_edges e JOIN knowledge_notes n ON n.id=e.source JOIN knowledge_notes t ON t.vault_id=n.vault_id AND t.path=?2 WHERE n.vault_id=?1 AND n.deleted=0 AND t.deleted=0 AND (e.target_ref=t.path OR e.target_ref=t.title COLLATE NOCASE OR EXISTS(SELECT 1 FROM aliases a WHERE a.note_id=t.path AND a.alias=e.target_ref COLLATE NOCASE)) ORDER BY n.path,e.start_line").map_err(|e|e.to_string())?;
        out = stmt
            .query_map(params![vault, path], |r| {
                Ok(crate::db::BacklinkInfo {
                    source_path: r.get(0)?,
                    source_title: r.get(1)?,
                    start_line: r.get(2)?,
                    end_line: r.get(2)?,
                    matched_text: None,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
    }
    let mut seen_sources: HashSet<String> = out.iter().map(|b| b.source_path.clone()).collect();

    // 2. Legacy block-aware backlink rows (with matched text + line range).
    let has_backlinks = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='backlinks')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    if has_backlinks {
        let normalized_candidate = crate::path_util::path_id(std::path::Path::new(path));
        for candidate_path in [path, normalized_candidate.as_str()] {
            let mut stmt = c
                .prepare(
                    "SELECT b.source_path,
                            COALESCE(n.title, k.title, b.source_path),
                            b.start_line,
                            b.end_line,
                            b.matched_text
                     FROM backlinks b
                     LEFT JOIN notes n ON n.id=b.source_path
                     LEFT JOIN knowledge_notes k ON k.path=b.source_path AND k.deleted=0
                     WHERE b.target_path=?1 AND b.source_path != ?1
                     ORDER BY b.source_path, b.start_line",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![candidate_path], |r| {
                    Ok(crate::db::BacklinkInfo {
                        source_path: r.get(0)?,
                        source_title: r.get(1)?,
                        start_line: r.get(2)?,
                        end_line: r.get(3)?,
                        matched_text: r.get(4)?,
                    })
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let info = row.map_err(|e| e.to_string())?;
                if seen_sources.insert(info.source_path.clone()) {
                    out.push(info);
                }
            }
        }
    }

    lap.mark("legacy rows");
    // 3. On-demand unlinked-mention discovery via `knowledge_fts` BM25/phrase
    // search for the active note's title and aliases. Only ever runs for the
    // one active note, never across the whole vault during indexing.
    let target_meta: Option<(String, String)> = c
        .query_row(
            "SELECT title, path FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0",
            params![vault, path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let title = target_meta
        .as_ref()
        .map(|(title, _)| title.clone())
        .or_else(|| {
            c.query_row("SELECT title FROM notes WHERE id=?1", params![path], |r| r.get(0))
                .ok()
        });
    let mut terms: Vec<String> = Vec::new();
    if let Some(title) = title {
        let title = title.trim();
        if !title.is_empty() {
            terms.push(title.to_string());
        }
    }
    if let Ok(mut stmt) = c.prepare("SELECT alias FROM aliases WHERE note_id=?1 AND trim(alias)!=''") {
        if let Ok(rows) = stmt.query_map(params![path], |r| r.get::<_, String>(0)) {
            for alias in rows.flatten() {
                if terms.len() >= 8 {
                    break;
                }
                terms.push(alias);
            }
        }
    }
    let has_fts = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='knowledge_fts')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    if has_fts && !terms.is_empty() {
        let root: Option<String> = c
            .query_row(
                "SELECT root FROM knowledge_vaults WHERE id=?1",
                params![vault],
                |r| r.get(0),
            )
            .ok();
        let hits = mention_candidates(c, vault, &terms, path, 25)?;
        lap.mark("mentions");
        for note_path in hits {
            if !seen_sources.insert(note_path.clone()) {
                continue;
            }
            if let Some(root) = root.as_deref() {
                if crate::path_util::relative_to(
                    std::path::Path::new(root),
                    std::path::Path::new(&note_path),
                )
                .is_none()
                {
                    continue;
                }
            }
            let source_title: String = c
                .query_row(
                    "SELECT COALESCE(n.title, k.title, ?1)
                     FROM (SELECT ?1 AS id) base
                     LEFT JOIN notes n ON n.id=base.id
                     LEFT JOIN knowledge_notes k ON k.path=base.id AND k.deleted=0",
                    params![note_path],
                    |r| r.get(0),
                )
                .unwrap_or_else(|_| note_path.clone());
            out.push(crate::db::BacklinkInfo {
                source_path: note_path,
                source_title,
                start_line: 1,
                end_line: 1,
                matched_text: None,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    fn fixture() -> (Connection, String, String) {
        let c = Connection::open_in_memory().unwrap();
        super::super::schema::migrate(&c).unwrap();
        c.execute_batch("CREATE TABLE tags(note_id TEXT,tag_name TEXT); CREATE TABLE aliases(note_id TEXT,alias TEXT)").unwrap();
        let a = super::super::vault(&c, std::path::Path::new("/a")).unwrap();
        let b = super::super::vault(&c, std::path::Path::new("/b")).unwrap();
        (c, a, b)
    }
    #[test]
    fn unopened_notes_filters_deletions_and_vault_isolation() {
        let (c, a, b) = fixture();
        super::super::sync(&c, &a, "/a/one.md", "Quantum information ^anchor").unwrap();
        super::super::sync(&c, &b, "/b/two.md", "Quantum mechanics").unwrap();
        let q = SearchQuery {
            text: "Quantum".into(),
            ..Default::default()
        };
        let found = lexical(&c, &a, &q).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "/a/one.md");
        let q = SearchQuery {
            text: "Quantum".into(),
            tag: Some("physics".into()),
            ..Default::default()
        };
        assert!(lexical(&c, &a, &q).unwrap().is_empty());
        c.execute("INSERT INTO tags VALUES ('/a/one.md','physics')", [])
            .unwrap();
        assert_eq!(lexical(&c, &a, &q).unwrap().len(), 1);
        super::super::remove(&c, "/a/one.md").unwrap();
        assert!(lexical(&c, &a, &q).unwrap().is_empty());
    }
    #[test]
    fn tag_only_search_works_for_all_tag_spellings() {
        let (c, a, _) = fixture();
        super::super::sync(&c, &a, "/a/one.md", "Quantum information").unwrap();
        c.execute_batch("CREATE TABLE IF NOT EXISTS tags(note_id TEXT,tag_name TEXT); CREATE TABLE IF NOT EXISTS aliases(note_id TEXT,alias TEXT)").ok();
        c.execute("INSERT INTO tags VALUES ('/a/one.md','Biology')", []).unwrap();
        for tag in ["Biology", "@biology", "#BIOLOGY"] {
            let hits = lexical(
                &c,
                &a,
                &SearchQuery {
                    text: String::new(),
                    tag: Some(tag.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(hits.len(), 1, "tag {tag} should match");
            assert_eq!(hits[0].path, "/a/one.md");
        }
        let empty = lexical(
            &c,
            &a,
            &SearchQuery {
                text: String::new(),
                tag: Some("@".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(empty.is_empty());
    }
    #[test]
    fn tag_only_search_returns_snippets_and_handles_at_hash_spellings() {
        let (c, a, _) = fixture();
        super::super::sync(
            &c,
            &a,
            "/a/one.md",
            "# Transport\n\nQuantum information about membranes and water.",
        )
        .unwrap();
        c.execute("INSERT INTO tags VALUES ('/a/one.md','@Biology')", [])
            .unwrap();
        for tag in ["Biology", "@biology", "#BIOLOGY"] {
            let hits = lexical(
                &c,
                &a,
                &SearchQuery {
                    text: String::new(),
                    tag: Some(tag.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(hits.len(), 1, "tag {tag} should match");
            assert!(
                hits[0].snippet.contains("Quantum information"),
                "tag-only hit should carry a readable snippet, got {:?}",
                hits[0].snippet
            );
            assert_eq!(hits[0].match_kind.as_deref(), Some("tag"));
            assert!(hits[0].heading.is_none());
        }
    }
    #[test]
    fn prefix_matches_title_and_body_words() {
        let (c, a, _) = fixture();
        super::super::sync(&c, &a, "/a/neuroscience.md", "Cells of the brain").unwrap();
        super::super::sync(
            &c,
            &a,
            "/a/cell.md",
            "Neuroscience studies neurons and synapses.",
        )
        .unwrap();
        super::super::sync(&c, &a, "/a/barrier.md", "The lipid membrane is selective.").unwrap();

        let title_hits = lexical(
            &c,
            &a,
            &SearchQuery {
                text: "neuro".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let title_note = title_hits
            .iter()
            .find(|hit| hit.path == "/a/neuroscience.md")
            .expect("prefix should match neuroscience title");
        assert_eq!(title_note.match_kind.as_deref(), Some("title"));
        assert_eq!(title_note.snippet, "neuroscience");
        let body_note = title_hits
            .iter()
            .find(|hit| hit.path == "/a/cell.md")
            .expect("prefix should match neuroscience body word");
        assert_eq!(body_note.match_kind.as_deref(), Some("content"));
        assert!(body_note.snippet.to_lowercase().contains("neuroscience"));

        let mem_hits = lexical(
            &c,
            &a,
            &SearchQuery {
                text: "mem".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let mem = mem_hits
            .iter()
            .find(|hit| hit.path == "/a/barrier.md")
            .expect("prefix should match membrane body");
        assert_eq!(mem.match_kind.as_deref(), Some("content"));
    }
    #[test]
    fn alias_lookup_reports_alias_match_kind_and_snippet() {
        let (c, a, _) = fixture();
        super::super::sync(&c, &a, "/a/cell.md", "Unrelated body text").unwrap();
        c.execute(
            "INSERT INTO aliases VALUES ('/a/cell.md','Plasma Membrane')",
            [],
        )
        .unwrap();
        let hits = lexical(
            &c,
            &a,
            &SearchQuery {
                text: "plasma".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "/a/cell.md");
        assert_eq!(hits[0].match_kind.as_deref(), Some("alias"));
        assert_eq!(hits[0].snippet, "Plasma Membrane");
        assert!(hits[0].block_id.is_none());
        let prefixed = lexical(
            &c,
            &a,
            &SearchQuery {
                text: "memb".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(prefixed[0].match_kind.as_deref(), Some("alias"));
    }
    #[test]
    fn tag_lookup_works_without_at_prefix_and_uses_metadata_index() {
        let (c, a, _) = fixture();
        super::super::sync(&c, &a, "/a/cell.md", "Unrelated body text").unwrap();
        c.execute("INSERT INTO tags VALUES ('/a/cell.md','@Cytology')", [])
            .unwrap();
        super::super::refresh_meta_fts(&c, "/a/cell.md").unwrap();
        for query in ["cyto", "@cyto", "#CYTOLOGY"] {
            let hits = lexical(
                &c,
                &a,
                &SearchQuery {
                    text: query.into(),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(hits.len(), 1, "query {query} should match tag");
            assert_eq!(hits[0].match_kind.as_deref(), Some("tag"));
            assert_eq!(hits[0].snippet, "@Cytology");
            assert!(hits[0].block_id.is_none());
        }
        let meta: String = c
            .query_row(
                "SELECT text FROM knowledge_fts WHERE block_id='__meta__' AND note_id=(SELECT id FROM knowledge_notes WHERE path='/a/cell.md')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(meta.contains("Cytology"), "metadata row should carry tags: {meta}");
    }
    #[test]
    fn heading_and_body_query_matches_with_breadcrumb() {
        let (c, a, _) = fixture();
        super::super::sync(
            &c,
            &a,
            "/a/cell.md",
            "# Mitochondria\n\nATP is produced by oxidative phosphorylation.",
        )
        .unwrap();
        let combined = lexical(
            &c,
            &a,
            &SearchQuery {
                text: "mitochondria atp".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(combined.len(), 1);
        assert_eq!(combined[0].path, "/a/cell.md");
        assert_eq!(combined[0].match_kind.as_deref(), Some("content"));
        assert_eq!(combined[0].heading.as_deref(), Some("Mitochondria"));
        assert!(combined[0].block_id.is_some());
        assert!(combined[0].snippet.contains("ATP"));
        // Raw display text stays free of the synthetic breadcrumb prefix.
        let raw: String = c
            .query_row(
                "SELECT text FROM knowledge_blocks WHERE note_id=(SELECT id FROM knowledge_notes WHERE path='/a/cell.md') AND kind='paragraph' AND deleted=0 LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!raw.contains("Mitochondria"));
        let indexed: String = c
            .query_row(
                "SELECT text FROM knowledge_fts WHERE note_id=(SELECT id FROM knowledge_notes WHERE path='/a/cell.md') AND block_id=(SELECT id FROM knowledge_blocks WHERE note_id=(SELECT id FROM knowledge_notes WHERE path='/a/cell.md') AND kind='paragraph' AND deleted=0 LIMIT 1)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(indexed.starts_with("Mitochondria\n"), "{indexed}");

        let heading_only = lexical(
            &c,
            &a,
            &SearchQuery {
                text: "mitochondria".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(heading_only[0].match_kind.as_deref(), Some("heading"));
        assert_eq!(heading_only[0].heading.as_deref(), Some("Mitochondria"));
        assert_eq!(heading_only[0].snippet, "Mitochondria");
        let heading_block: String = c
            .query_row(
                "SELECT id FROM knowledge_blocks WHERE note_id=(SELECT id FROM knowledge_notes WHERE path='/a/cell.md') AND kind='heading' AND deleted=0 LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(heading_only[0].block_id.as_deref(), Some(heading_block.as_str()));
    }
    #[test]
    fn caret_anchor_lookup_returns_block_match() {
        let (c, a, _) = fixture();
        super::super::sync(&c, &a, "/a/target.md", "Stable passage ^stable").unwrap();
        let hits = lexical(
            &c,
            &a,
            &SearchQuery {
                text: "^stable".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].match_kind.as_deref(), Some("block"));
        assert_eq!(hits[0].heading, None);
        assert!(hits[0].block_id.is_some());
        assert!(hits[0].snippet.contains("Stable passage"));
        let anchor: String = c
            .query_row(
                "SELECT anchor FROM knowledge_blocks WHERE id=?1",
                [hits[0].block_id.as_deref().unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(anchor, "stable");
    }
    #[test]
    fn match_kind_priority_orders_title_alias_tag_heading_block_content() {
        let (c, a, _) = fixture();
        // Title note.
        super::super::sync(&c, &a, "/a/biology.md", "Unrelated first body.").unwrap();
        // Alias note.
        super::super::sync(&c, &a, "/a/alias-note.md", "Unrelated second body.").unwrap();
        c.execute("INSERT INTO aliases VALUES ('/a/alias-note.md','Biology')", [])
            .unwrap();
        // Tag note.
        super::super::sync(&c, &a, "/a/tag-note.md", "Unrelated third body.").unwrap();
        c.execute("INSERT INTO tags VALUES ('/a/tag-note.md','biology')", [])
            .unwrap();
        // Heading note.
        super::super::sync(
            &c,
            &a,
            "/a/heading-note.md",
            "# Biology\n\nUnrelated fourth body.",
        )
        .unwrap();
        // Block anchor note.
        super::super::sync(&c, &a, "/a/block-note.md", "Unrelated text ^bio").unwrap();
        // Content note.
        super::super::sync(&c, &a, "/a/content-note.md", "Biology appears in the body.")
            .unwrap();

        let hits = lexical(
            &c,
            &a,
            &SearchQuery {
                text: "bio".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let kinds: Vec<&str> = hits
            .iter()
            .map(|hit| hit.match_kind.as_deref().unwrap_or(""))
            .collect();
        assert_eq!(
            kinds,
            vec!["title", "alias", "tag", "heading", "block", "content"],
            "unexpected ordering/kinds: {kinds:?}"
        );
        let paths: Vec<&str> = hits.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "/a/biology.md",
                "/a/alias-note.md",
                "/a/tag-note.md",
                "/a/heading-note.md",
                "/a/block-note.md",
                "/a/content-note.md",
            ]
        );
    }
    #[test]
    fn trace_anchor_prefers_real_note_and_never_invents_query_node() {
        fn hit(path: &str) -> SearchHit {
            SearchHit {
                note_id: path.into(),
                block_id: None,
                path: path.into(),
                title: path.into(),
                snippet: String::new(),
                lexical: Some(1.0),
                semantic: None,
                score: 0.0,
                match_kind: None,
                heading: None,
            }
        }
        let lex = vec![hit("/vault/a.md")];
        assert_eq!(
            trace_anchor_from_hits(None, &lex, &lex, &[]).as_deref(),
            Some("/vault/a.md")
        );
        assert_eq!(
            trace_anchor_from_hits(Some("/vault/active.md"), &lex, &lex, &[]).as_deref(),
            Some("/vault/active.md")
        );
        assert_eq!(trace_anchor_from_hits(None, &[], &[], &[]), None);
    }
    #[test]
    fn explicit_block_edges_keep_source_and_incoming_links() {
        let (c, a, _) = fixture();
        super::super::sync(&c, &a, "/a/one.md", "[[two#^anchor]]\n\n```\n[[fake]]\n```").unwrap();
        super::super::sync(&c, &a, "/a/two.md", "Target ^anchor").unwrap();
        let edges = relations(
            &c,
            &a,
            &RelationQuery {
                kinds: vec!["block".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(edges.len(), 1);
        assert!(edges[0].source_block.is_some());
        assert_eq!(edges[0].target_anchor.as_deref(), Some("anchor"));
        assert!(edges[0].target_block.is_some());
        let incoming = backlinks(&c, &a, "/a/two.md").unwrap();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].source_path, "/a/one.md");
        assert_eq!(graph(&c, &a).unwrap().links.len(), 1);
    }
    #[test]
    fn graph_skips_unresolved_citation_edges_but_keeps_real_links() {
        let (c, a, _) = fixture();
        super::super::sync(&c, &a, "/a/source.md", "[[Future Note]]").unwrap();
        let source_block: String = c
            .query_row(
                "SELECT b.id FROM knowledge_blocks b JOIN knowledge_notes n ON n.id=b.note_id WHERE n.path='/a/source.md' AND b.deleted=0 LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let source_id: String = c
            .query_row(
                "SELECT id FROM knowledge_notes WHERE path='/a/source.md' AND deleted=0",
                [],
                |r| r.get(0),
            )
            .unwrap();
        for target in ["1", "Note 1", "nb 1", "Future Note"] {
            c.execute(
                "INSERT OR IGNORE INTO knowledge_edges(source,source_block,target_ref,target_anchor,start_line) VALUES (?1,?2,?3,NULL,1)",
                params![source_id, source_block, target],
            )
            .unwrap();
        }
        let projected = graph(&c, &a).unwrap();
        assert_eq!(projected.links.len(), 1);
        assert_eq!(projected.links[0].target, "Future Note");
        assert!(projected
            .nodes
            .iter()
            .all(|n| !matches!(n.id.as_str(), "1" | "Note 1" | "nb 1")));

        // A real note with a citation-shaped title resolves, so its edge stays
        // (edges point at the canonical vault-relative node id).
        super::super::sync(&c, &a, "/a/Note 1.md", "Target").unwrap();
        let projected = graph(&c, &a).unwrap();
        assert!(projected
            .links
            .iter()
            .any(|link| link.target == "Note 1.md"));
    }
    #[test]
    #[ignore = "100k-block load fixture; run explicitly"]
    fn hundred_thousand_blocks() {
        let (c, a, _) = fixture();
        for note in 0..100 {
            let text = (0..1000)
                .map(|b| format!("Note {note} passage {b} about quantum information.\n\n"))
                .collect::<String>();
            super::super::sync(&c, &a, &format!("/a/n{note}.md"), &text).unwrap();
        }
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM knowledge_blocks WHERE deleted=0",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            100000
        );
        let page = lexical(
            &c,
            &a,
            &SearchQuery {
                text: "quantum".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page.len(), 100);
    }
}

#[cfg(test)]
pub(crate) mod scale_timing {
    use super::*;
    use std::time::Instant;

    /// A vault of `count` one-block notes written straight into the index.
    /// Every block contains "common"; block text also carries its number.
    pub(crate) fn synthetic_vault(c: &Connection, root: &str, count: usize, common_every: usize) -> String {
        let vault = super::super::vault(c, std::path::Path::new(root)).unwrap();
        c.execute_batch("BEGIN").unwrap();
        for i in 0..count {
            let id = format!("{vault}-{i}");
            let path = crate::path_util::path_id(&std::path::Path::new(root).join(format!("n{i:07}.md")));
            let title = format!("Note {i:07}");
            let word = if i % common_every == 0 { "common" } else { "plain" };
            let text = format!("{word} filler words about subject number{i}");
            c.prepare_cached("INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES(?1,?2,?3,?4)")
                .unwrap()
                .execute(rusqlite::params![format!("{id}-b"), id, title, text])
                .unwrap();
            let rowid = c.last_insert_rowid();
            c.prepare_cached("INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES(?1,?2,?3,?4,'h')")
                .unwrap()
                .execute(rusqlite::params![id, vault, path, title])
                .unwrap();
            c.prepare_cached("INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES('__meta__',?1,?2,'')")
                .unwrap()
                .execute(rusqlite::params![id, title])
                .unwrap();
            c.prepare_cached("INSERT INTO knowledge_note_meta(note_id,fts_rowid) VALUES(?1,?2)")
                .unwrap()
                .execute(rusqlite::params![id, c.last_insert_rowid()])
                .unwrap();
            c.prepare_cached(
                "INSERT INTO knowledge_blocks(id,note_id,text,kind,heading_path,hash,ordinal,start_line,end_line,fts_rowid)
                 VALUES(?1,?2,?3,'paragraph','[]','h',0,1,1,?4)",
            )
            .unwrap()
            .execute(rusqlite::params![format!("{id}-b"), id, text, rowid])
            .unwrap();
        }
        c.execute_batch("COMMIT").unwrap();
        crate::resolver::mark_edge_targets_ready(c, &vault);
        vault
    }

    #[test]
    fn keyword_candidates_reach_a_small_vault_beside_a_huge_one() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        // Every note of the big vault says "common"; few of the small one do.
        let big = synthetic_vault(&c, "/big", 21_000, 1);
        let small = synthetic_vault(&c, "/small", 50, 20);
        let terms = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let found = keyword_candidates(&c, &small, &terms(&["common"]), "", 10).unwrap();
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.iter().all(|path| path.contains("small")), "{found:?}");
        // Too common to rank in the big vault: bounded, still from that vault.
        let found = keyword_candidates(&c, &big, &terms(&["common"]), "", 10).unwrap();
        assert_eq!(found.len(), 10);
        assert!(found.iter().all(|path| path.contains("big")), "{found:?}");
        // A rare word still ranks beside a word that is in every note.
        let found =
            keyword_candidates(&c, &big, &terms(&["common", "number17000"]), "", 10).unwrap();
        assert!(found[0].ends_with("n0017000.md"), "{found:?}");
        let own = found[0].clone();
        let again = keyword_candidates(&c, &big, &terms(&["number17000"]), &own, 10).unwrap();
        assert!(again.is_empty(), "the note itself is excluded: {again:?}");
    }

    /// Reading notes only for the best rows must name the notes that joining
    /// every match and sorting did, up to which of equally ranked notes.
    #[test]
    fn ranked_keyword_notes_match_a_full_join() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let big = synthetic_vault(&c, "/big", 600, 1);
        synthetic_vault(&c, "/other", 100, 1);
        let exclude: String = c
            .query_row(
                "SELECT path FROM knowledge_notes WHERE vault_id=?1 LIMIT 1",
                [&big],
                |r| r.get(0),
            )
            .unwrap();
        for limit in [1, 3, 32, 1_000] {
            for query in ["\"common\"", "\"number17\" OR \"number40\" OR \"common\""] {
                let mut joined = c
                    .prepare(MENTION_CANDIDATES_SQL)
                    .unwrap()
                    .query_map(params![query, big, exclude, -1], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
                    })
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap();
                let best = |hits: &mut Vec<(String, f64)>| {
                    hits.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
                    let mut seen = HashSet::new();
                    hits.iter()
                        .filter(|hit| seen.insert(hit.0.clone()))
                        .take(limit)
                        .map(|hit| hit.1)
                        .collect::<Vec<_>>()
                };
                let mut ranked =
                    ranked_notes(&c, false, query, &big, &exclude, limit).unwrap();
                assert!(ranked.iter().all(|hit| joined.contains(hit)), "{query} {limit}");
                assert_eq!(best(&mut ranked), best(&mut joined), "{query} {limit}");
            }
        }
    }

    #[test]
    fn keyword_ranking_reads_rows_by_key() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let plan = |sql: &str| -> String {
            let unbound = vec![rusqlite::types::Value::Null; sql.matches('?').count()];
            c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(rusqlite::params_from_iter(unbound), |r| r.get::<_, String>(3))
                .unwrap()
                .map(|row| row.unwrap())
                .collect::<Vec<_>>()
                .join("; ")
        };
        let ranked = plan(RANKED_ROWS_SQL);
        assert!(ranked.contains("SCAN f VIRTUAL TABLE INDEX"), "{ranked}");
        assert!(!ranked.contains("knowledge_notes"), "{ranked}");
        let note = plan(ROW_NOTE_SQL);
        assert!(note.contains("VIRTUAL TABLE INDEX 0:="), "{note}");
        assert!(note.contains("SEARCH n "), "{note}");
    }

    #[test]
    fn a_small_vault_is_searched_without_walking_the_large_one() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let big = synthetic_vault(&c, "/big", 9_000, 1);
        let small = synthetic_vault(&c, "/small", 50, 20);
        let scoped = fts_sql(&c, &small, FTS_BLOCK_SQL).unwrap();
        assert!(scoped.contains("FROM temp.scoped_fts f"), "{scoped}");
        let copied: i64 = c
            .query_row("SELECT count(*) FROM temp.scoped_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(copied, 100);
        let query = SearchQuery {
            text: "common".into(),
            ..Default::default()
        };
        assert_eq!(lexical(&c, &small, &query).unwrap().len(), 3);
        assert_eq!(
            mention_candidates(&c, &small, &["common".into()], "", 10)
                .unwrap()
                .len(),
            3
        );
        // The large vault keeps using the shared index.
        assert_eq!(fts_sql(&c, &big, FTS_BLOCK_SQL).unwrap(), FTS_BLOCK_SQL);
        assert!(!lexical(&c, &big, &query).unwrap().is_empty());
    }

    #[test]
    fn a_newer_search_in_a_group_supersedes_the_older_one() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let vault = synthetic_vault(&c, "/big", 20, 1);
        let query = SearchQuery {
            text: "common".into(),
            request_group: Some("picker-test".into()),
            ..Default::default()
        };
        let older = begin_search_group(&c, &query);
        let newer = begin_search_group(&c, &query);
        assert!(is_group_cancelled(&older));
        assert!(!is_group_cancelled(&newer));
        let run = older.as_ref().unwrap();
        assert_eq!(
            lexical_with_cancel(&c, &vault, &query, Some(run.cancelled.as_ref())).unwrap_err(),
            "CANCELLED: superseded"
        );
        // Dropping the older run must not forget the newer one.
        drop(older);
        assert!(search_groups().lock().unwrap().contains_key("picker-test"));
    }

    #[test]
    fn relations_of_one_note_list_both_directions() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let vault = super::super::vault(&c, &root).unwrap();
        let add = |name: &str, body: &str| {
            let path = crate::path_util::path_id(&root.join(name));
            std::fs::write(&path, body).unwrap();
            super::super::sync(&c, &vault, &path, body).unwrap().0
        };
        let a = add("A.md", "[[B]]");
        let b = add("B.md", "[[C]]");
        add("C.md", "end");
        let out = relations(
            &c,
            &vault,
            &RelationQuery {
                note_id: Some(b.clone()),
                kinds: vec![],
                offset: 0,
                limit: 0,
            },
        )
        .unwrap();
        assert!(out.iter().any(|r| r.source == b), "outgoing");
        assert!(out.iter().any(|r| r.source == a), "incoming");
    }

    #[test]
    fn text_queries_start_at_the_fts_index() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let meta = build_dynamic_sql(FTS_META_SQL, None, 4);
        let block = build_dynamic_sql(FTS_BLOCK_SQL, None, 4);
        let wanted = build_dynamic_sql(FTS_BLOCK_WANTED_SQL, Some(4), 0);
        for sql in [meta.as_str(), block.as_str(), wanted.as_str(), MENTION_CANDIDATES_SQL] {
            let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let params: Vec<String> = (0..stmt.parameter_count()).map(|_| "1".into()).collect();
            let plan: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(params), |r| r.get(3))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let plan = plan.join("\n");
            assert!(plan.contains("VIRTUAL TABLE"), "{sql}: {plan}");
            assert!(!plan.contains("knowledge_notes_vault"), "{sql}: {plan}");
            assert!(!plan.contains("AUTOMATIC"), "{sql}: {plan}");
        }
    }

    fn timed<T>(f: impl FnOnce() -> T) -> (T, f64) {
        let started = Instant::now();
        let value = f();
        (value, started.elapsed().as_secs_f64() * 1000.0)
    }

    /// Run with `cargo test --lib scale_timing -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing report"]
    fn search_links_and_mentions_at_two_vault_sizes() {
        for count in [10_000usize, 100_000] {
            let c = crate::db::Database::open(":memory:").unwrap().conn;
            let big = synthetic_vault(&c, "/big", count, 1);
            let small = synthetic_vault(&c, "/small", 50, 20);
            // The steady state: resolved edges are current too.
            for (vault, root) in [(&big, "/big"), (&small, "/small")] {
                crate::resolver::rebuild_resolved_edges(&c, vault, std::path::Path::new(root), None, 2000)
                    .unwrap();
                assert!(crate::resolver::resolved_edges_current(&c, vault));
            }
            let search = |vault: &str, text: &str| {
                timed(|| {
                    lexical(&c, vault, &SearchQuery { text: text.into(), ..Default::default() })
                        .unwrap()
                        .len()
                })
            };
            let (hits, common) = search(&big, "common");
            let (letter_hits, letter) = search(&big, "c");
            assert!(crate::resolver::resolved_edges_current(&c, &big));
            assert!(crate::resolver::resolved_edges_current(&c, &big));
            let (small_hits, small_common) = search(&small, "common");
            let (_, small_letter) = search(&small, "c");
            let path = crate::path_util::path_id(&std::path::Path::new("/big").join("n0000001.md"));
            let (links, backlink_ms) = timed(|| backlinks(&c, &big, &path).unwrap().len());
            let content = "Some words about Note 0000007 and Note 0000009 in a common paragraph. ".repeat(40);
            let (mentions, mention_ms) = timed(|| {
                crate::linker::mentions::auto_link_candidates(&c, &big, &path, &content)
                    .unwrap()
                    .len()
            });
            println!(
                "notes={count} common={common:.1}ms({hits}) one-letter={letter:.1}ms({letter_hits}) \
                 small-vault common={small_common:.1}ms({small_hits}) one-letter={small_letter:.1}ms \
                 backlinks={backlink_ms:.1}ms({links}) mentions={mention_ms:.1}ms({mentions})"
            );
            assert_eq!(small_hits, 3);
        }
    }
    fn read_with<T>(limits: Option<Limits>, f: impl FnOnce() -> T) -> (T, usize) {
        TEST_LIMITS.with(|cell| cell.set(limits));
        ROWS_READ.with(|rows| rows.set(0));
        let value = f();
        TEST_LIMITS.with(|cell| cell.set(None));
        (value, ROWS_READ.with(|rows| rows.get()))
    }

    fn fallbacks() -> usize {
        FALLBACKS.with(|count| count.replace(0))
    }

    fn outline(hits: &[SearchHit]) -> Vec<(String, Option<String>, Option<String>, String)> {
        hits.iter()
            .map(|hit| {
                (
                    hit.path.clone(),
                    hit.match_kind.clone(),
                    hit.block_id.clone(),
                    hit.snippet.clone(),
                )
            })
            .collect()
    }

    fn text_query(text: &str) -> SearchQuery {
        SearchQuery {
            text: text.into(),
            ..Default::default()
        }
    }

    const SMALL_LIMITS: Limits = Limits {
        broad_word_rows: 1_000.0,
        scan_rows: 6_000,
    };

    #[test]
    fn rows_read_for_a_common_word_do_not_grow_with_the_vault() {
        let queries = [
            "common",
            "com",
            "common filler",
            "comm subj",
            "common number17",
            "zzzznotfound",
        ];
        let read = |count: usize| {
            let c = crate::db::Database::open(":memory:").unwrap().conn;
            let vault = synthetic_vault(&c, "/big", count, 1);
            queries.map(|text| {
                let (hits, rows) = read_with(Some(SMALL_LIMITS), || {
                    lexical(&c, &vault, &text_query(text)).unwrap()
                });
                assert_eq!(hits.is_empty(), text == "zzzznotfound", "{text}");
                rows
            })
        };
        let small = read(4_000);
        let large = read(16_000);
        for ((text, small), large) in queries.iter().zip(small).zip(large) {
            // The sample and at most one stretch of the index.
            let bound = (SAMPLE_STRETCHES * SAMPLE_ROWS) as usize + 6_000;
            assert!(small <= bound && large <= bound, "{text}: {small} then {large}");
            assert!(large <= small + small / 10 + 50, "{text}: {small} then {large}");
        }
    }

    /// With a rare word among them, a word not much more common than it is
    /// matched by the index too, instead of being looked for row by row.
    #[test]
    fn a_word_nearly_as_rare_as_the_rarest_is_left_to_the_index() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let vault = synthetic_vault(&c, "/big", 12_000, 1);
        // In one row of 3, one of 16 and one of 40.
        for (word, every) in [("wide", 3), ("middle", 16), ("seldom", 40)] {
            c.execute(
                &format!("UPDATE knowledge_fts SET text=text||' {word}' WHERE rowid%{every}=1"),
                [],
            )
            .unwrap();
        }
        let both: usize = c
            .query_row(
                "SELECT count(*) FROM knowledge_fts WHERE knowledge_fts MATCH 'middle seldom'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let query = text_query("wide middle seldom");
        let index = lexical(&c, &vault, &query).unwrap();
        let (hits, rows) = read_with(Some(SMALL_LIMITS), || lexical(&c, &vault, &query).unwrap());
        let paths = |hits: &[SearchHit]| {
            let mut paths: Vec<String> = hits.iter().map(|hit| hit.path.clone()).collect();
            paths.sort();
            paths
        };
        assert!(!index.is_empty());
        assert_eq!(paths(&hits), paths(&index));
        let sample = (SAMPLE_STRETCHES * SAMPLE_ROWS) as usize;
        assert!(rows <= sample + both, "{rows} rows read, {both} have both words");
    }

    /// Two common words that seldom share a row must still find every row
    /// that has both.
    #[test]
    fn common_words_that_seldom_meet_are_still_found() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let vault = synthetic_vault(&c, "/big", 8_000, 2);
        // Half the notes say "common", half "plain"; a few say both.
        c.execute(
            "UPDATE knowledge_fts SET text=text||' plain'
             WHERE block_id IN (SELECT id FROM knowledge_blocks WHERE text LIKE 'common %4')",
            [],
        )
        .unwrap();
        let query = text_query("common plain");
        let index = lexical(&c, &vault, &query).unwrap();
        assert!(!index.is_empty());
        let (rows, _) = read_with(Some(SMALL_LIMITS), || lexical(&c, &vault, &query).unwrap());
        let ids = |hits: &[SearchHit]| {
            let mut ids: Vec<String> = hits.iter().map(|hit| hit.note_id.clone()).collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(&rows), ids(&index));
    }

    /// Reading rows for a common word must name what matching it through the
    /// index does.
    #[test]
    fn common_words_read_from_rows_match_the_index() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let vault = synthetic_vault(&c, "/big", 1_500, 1);
        synthetic_vault(&c, "/other", 100, 1);
        c.execute(
            "INSERT OR IGNORE INTO notes(id,title,path) SELECT path,title,path FROM knowledge_notes",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tags(note_id,tag_name)
             SELECT path,'Few' FROM knowledge_notes WHERE title LIKE '%7' AND vault_id=?1",
            [&vault],
        )
        .unwrap();
        // Words inside a multi-word alias are only in a metadata row, and an
        // accented word is indexed without its accent.
        c.execute(
            "UPDATE knowledge_fts SET text='the common Caf\u{e9} alias'
             WHERE rowid IN (SELECT fts_rowid FROM knowledge_note_meta WHERE note_id=?1)",
            [format!("{vault}-9")],
        )
        .unwrap();
        for text in ["common", "com", "common filler", "comm subj", "common number17", "cafe common"] {
            for (tag, folder) in [(None, None), (Some("few"), None), (None, Some("/big"))] {
                let query = SearchQuery {
                    folder: folder.map(str::to_string),
                    tag: tag.map(str::to_string),
                    ..text_query(text)
                };
                let index = lexical(&c, &vault, &query).unwrap();
                let (rows, read) =
                    read_with(Some(SMALL_LIMITS), || lexical(&c, &vault, &query).unwrap());
                assert!(read > 0, "{text}");
                assert_eq!(outline(&rows), outline(&index), "{text} {tag:?}");
            }
        }
    }

    /// Reading rows for a common word must not lose matches that sit late in
    /// the index, as the notes of one folder or of a later vault do.
    #[test]
    fn common_words_stored_late_are_found() {
        let found = |c: &Connection, vault: &str, query: &SearchQuery| {
            let index = lexical(c, vault, query).unwrap();
            let (rows, _) = read_with(Some(SMALL_LIMITS), || lexical(c, vault, query).unwrap());
            assert!(!index.is_empty());
            assert_eq!(rows.len(), index.len(), "{} {:?}", query.text, query.tag);
            assert!(rows.iter().all(|hit| hit.note_id.starts_with(vault)));
        };

        // A word only in the last third of one vault.
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let vault = synthetic_vault(&c, "/big", 9_000, 1);
        c.execute(
            "UPDATE knowledge_fts SET text=replace(text,'common','journal')
             WHERE rowid>12000 AND block_id!='__meta__'",
            [],
        )
        .unwrap();
        found(&c, &vault, &text_query("journal"));

        // A second vault stored after a first one, and the first one.
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let first = synthetic_vault(&c, "/first", 6_000, 1);
        let second = synthetic_vault(&c, "/second", 6_000, 1);
        for vault in [&first, &second] {
            found(&c, vault, &text_query("common"));
        }

        // A filter allowing more than `FILTERED_NOTES` notes, all stored late.
        c.execute(
            "INSERT OR IGNORE INTO notes(id,title,path) SELECT path,title,path FROM knowledge_notes",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tags(note_id,tag_name) SELECT path,'late' FROM knowledge_notes
             WHERE vault_id=?1 AND title>='Note 0003500'",
            [&first],
        )
        .unwrap();
        found(
            &c,
            &first,
            &SearchQuery {
                tag: Some("late".into()),
                ..text_query("common")
            },
        );
    }

    /// Rows are read for common words only as far as they can fill the result;
    /// a word the sample misses, or finds too rarely, goes through the index.
    #[test]
    fn a_short_row_read_is_answered_by_the_index() {
        // The word is in the sampled rows' stretches but in too few rows of
        // them to fill the result.
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let vault = synthetic_vault(&c, "/big", 9_000, 1);
        c.execute(
            "UPDATE knowledge_fts SET text=replace(text,'common','journal')
             WHERE block_id!='__meta__' AND (rowid%3=1 AND rowid<1200 OR rowid>15000)",
            [],
        )
        .unwrap();
        let query = text_query("journal");
        let index = lexical(&c, &vault, &query).unwrap();
        let (rows, _) = read_with(Some(SMALL_LIMITS), || lexical(&c, &vault, &query).unwrap());
        assert_eq!(rows.len(), index.len());

        // Where the sample looks the word is in every row, and nowhere else:
        // the rows read do not fill the result and the index is asked.
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let vault = synthetic_vault(&c, "/big", 9_000, 1);
        let step = 18_000 / SAMPLE_STRETCHES;
        c.execute(
            "UPDATE knowledge_fts SET text=replace(text,'common','journal')
             WHERE block_id!='__meta__' AND (rowid-1)%?1<?2",
            params![step, SAMPLE_ROWS],
        )
        .unwrap();
        let index = lexical(&c, &vault, &query).unwrap();
        fallbacks();
        let (rows, _) = read_with(Some(SMALL_LIMITS), || lexical(&c, &vault, &query).unwrap());
        assert_eq!(fallbacks(), 1);
        assert_eq!(outline(&rows), outline(&index));
    }

    /// The row reader splits and folds text as the index does, for every
    /// character of the basic plane.
    #[test]
    fn row_words_are_the_words_of_the_index() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        c.execute_batch(
            "CREATE VIRTUAL TABLE temp.folded USING fts5(text, tokenize='unicode61');
             CREATE VIRTUAL TABLE temp.folded_words USING fts5vocab(temp, folded, instance);
             BEGIN",
        )
        .unwrap();
        let text = |ch: char| format!("ab{ch}cd");
        let chars: Vec<char> = (0u32..=0xFFFF).filter_map(char::from_u32).collect();
        let mut insert = c.prepare("INSERT INTO temp.folded(rowid,text) VALUES(?1,?2)").unwrap();
        for ch in &chars {
            insert.execute(params![*ch as u32, text(*ch)]).unwrap();
        }
        let mut terms: HashMap<u32, Vec<String>> = HashMap::new();
        let mut stmt = c
            .prepare("SELECT doc,term FROM temp.folded_words ORDER BY doc,\"offset\"")
            .unwrap();
        for row in stmt
            .query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))
            .unwrap()
        {
            let (doc, term) = row.unwrap();
            terms.entry(doc).or_default().push(term);
        }
        let mut wrong = Vec::new();
        for ch in chars {
            let text = text(ch);
            let found = terms.get(&(ch as u32)).cloned().unwrap_or_default();
            let ours = row_words(&c, &text).unwrap();
            if ours != found {
                wrong.push(format!("U+{:04X} {ours:?} {found:?}", ch as u32));
            }
        }
        assert!(wrong.is_empty(), "{} differ: {:?}", wrong.len(), &wrong[..wrong.len().min(20)]);
        // A decomposed accent, as macOS file names have it.
        let cafe = Word {
            text: "cafe".into(),
            prefix: false,
        };
        assert!(has_word(&c, "Cafe\u{301} noir", &cafe).unwrap());
    }

    #[test]
    fn folder_filters_accept_native_relative_and_absolute_paths() {
        for (root, sep) in [("C:\\vault", "\\"), ("/home/vault", "/")] {
            let c = crate::db::Database::open(":memory:").unwrap().conn;
            let vault = synthetic_vault(&c, root, 40, 1);
            let stored: String = c
                .query_row("SELECT root FROM knowledge_vaults WHERE id=?1", [&vault], |r| r.get(0))
                .unwrap();
            // Notes 0..10 in `a_%`, 10..20 in `aX1`, 20..30 in `a_%\sub`.
            for i in 0..30 {
                let folder = match i / 10 {
                    0 => "a_%".to_string(),
                    1 => "aX1".to_string(),
                    _ => format!("a_%{sep}sub"),
                };
                c.execute(
                    "UPDATE knowledge_notes SET path=?2 WHERE id=?1",
                    params![format!("{vault}-{i}"), format!("{stored}{sep}{folder}{sep}n{i}.md")],
                )
                .unwrap();
            }
            let count = |folder: String| {
                let query = SearchQuery {
                    folder: Some(folder),
                    limit: 100,
                    ..text_query("common")
                };
                let hits = lexical(&c, &vault, &query).unwrap();
                let eligible_hits = (0..40)
                    .filter(|i| {
                        let path: String = c
                            .query_row(
                                "SELECT path FROM knowledge_notes WHERE id=?1",
                                [format!("{vault}-{i}")],
                                |r| r.get(0),
                            )
                            .unwrap();
                        eligible(&c, &path, &vault, &query).unwrap().is_some()
                    })
                    .count();
                assert_eq!(hits.len(), eligible_hits, "{:?}", query.folder);
                hits.len()
            };
            for folder in [
                "a_%".to_string(),
                "a_%/".to_string(),
                "a_%\\".to_string(),
                format!("{stored}{sep}a_%"),
                format!("{stored}{sep}a_%{sep}"),
                format!("{stored}/a_%"),
            ] {
                assert_eq!(count(folder.clone()), 20, "{folder}");
            }
            assert_eq!(count("a_%/sub".into()), 10);
            assert_eq!(count("a_%\\sub\\".into()), 10);
            assert_eq!(count(stored.clone()), 40);
            assert_eq!(count(String::new()), 40);
            for outside in ["/elsewhere/a_%", "D:\\a_%", "../a_%", "a_", "nothing"] {
                assert_eq!(count(outside.into()), 0, "{outside}");
            }
        }
    }

    /// A character asked about on one thread is answered on another without
    /// the other thread's connection asking SQLite again.
    #[test]
    fn a_character_learned_on_one_thread_is_known_on_another() {
        let ch = '\u{416}';
        let learned = std::thread::spawn(move || {
            let c = crate::db::Database::open(":memory:").unwrap().conn;
            char_class(&c, ch).unwrap()
        })
        .join()
        .unwrap();
        let (class, probes) = std::thread::spawn(move || {
            let c = crate::db::Database::open(":memory:").unwrap().conn;
            let class = char_class(&c, ch).unwrap();
            let probes: i64 = c
                .query_row(
                    "SELECT count(*) FROM sqlite_temp_master WHERE name='char_probe'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            (class, probes)
        })
        .join()
        .unwrap();
        assert_eq!(class, learned);
        assert_eq!(probes, 0, "the second thread asked SQLite about U+0416");
    }

    /// Database pages read from the file while `f` runs, with a cold page cache.
    fn pages_read(path: &std::path::Path, f: impl Fn(&Connection)) -> i32 {
        let c = Connection::open(path).unwrap();
        c.execute_batch("PRAGMA cache_size=-512; PRAGMA mmap_size=0;").unwrap();
        // The schema and the lookups a search does once are not counted.
        f(&c);
        let misses = |reset: i32| {
            let (mut now, mut high) = (0, 0);
            // SAFETY: the handle is this connection's own, on this thread.
            unsafe {
                rusqlite::ffi::sqlite3_db_status(
                    c.handle(),
                    rusqlite::ffi::SQLITE_DBSTATUS_CACHE_MISS,
                    &mut now,
                    &mut high,
                    reset,
                );
            }
            now
        };
        c.execute_batch("PRAGMA shrink_memory").unwrap();
        misses(1);
        f(&c);
        misses(0)
    }

    #[test]
    fn reading_ahead_changes_no_result() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ahead.sqlite");
        let c = crate::db::Database::open(&path).unwrap().conn;
        // Enough notes that both the matching rows and their notes are many.
        let vault = synthetic_vault(&c, "/v", 600, 2);
        let query = SearchQuery { text: "common".into(), ..Default::default() };
        let ids = || -> Vec<(String, Option<String>)> {
            lexical(&c, &vault, &query)
                .unwrap()
                .into_iter()
                .map(|hit| (hit.note_id, hit.block_id))
                .collect()
        };
        READ_AHEAD.with(|count| count.set(0));
        let plain = ids();
        assert_eq!(plain.len(), 300);
        READ_AHEAD_ALWAYS.with(|always| always.set(true));
        let ahead = ids();
        READ_AHEAD_ALWAYS.with(|always| always.set(false));
        assert!(READ_AHEAD.with(|count| count.get()) > 0);
        assert_eq!(ahead, plain);
        // The readers go through every item they are given without an error.
        let rowids: Vec<i64> = (1..=1200).collect();
        read_rows(&c, &rowids).unwrap();
        let notes: Vec<String> = (0..600).map(|i| format!("{vault}-{i}")).collect();
        let notes: Vec<&str> = notes.iter().map(String::as_str).collect();
        read_blocks(&c, &notes).unwrap();
    }

    #[test]
    fn metadata_matches_are_told_apart_without_reading_block_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("meta.sqlite");
        let c = crate::db::Database::open(&path).unwrap().conn;
        let vault = super::super::vault(&c, std::path::Path::new("/v")).unwrap();
        c.execute_batch("BEGIN").unwrap();
        for i in 0..400 {
            let id = format!("n{i}");
            let note = crate::path_util::path_id(&std::path::Path::new("/v").join(format!("{id}.md")));
            c.execute(
                "INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES(?1,?2,?3,?1,'h')",
                params![id, vault, note],
            )
            .unwrap();
            // A block of a page or more, so reading it shows.
            c.execute(
                "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES(?1||'-b',?1,?1,?2)",
                params![id, format!("shared {}", "filler ".repeat(900))],
            )
            .unwrap();
            c.execute(
                "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES('__meta__',?1,?1,?2)",
                params![id, if i % 100 == 0 { "shared" } else { "other" }],
            )
            .unwrap();
            c.execute(
                "INSERT INTO knowledge_note_meta(note_id,fts_rowid) VALUES(?1,?2)",
                params![id, c.last_insert_rowid()],
            )
            .unwrap();
        }
        c.execute_batch("COMMIT").unwrap();
        c.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_knowledge_note_meta_row ON knowledge_note_meta(fts_rowid)",
        )
        .unwrap();
        drop(c);
        let run = |c: &Connection| {
            let notes = meta_matches(c, &vault, "\"shared\"*", None, None).unwrap();
            let mut ids: Vec<String> = notes.into_iter().map(|(id, _, _)| id).collect();
            ids.sort();
            assert_eq!(ids, ["n0", "n100", "n200", "n300"]);
        };
        let pages = pages_read(&path, run);
        assert!(pages < 100, "read {pages} pages for 404 matches of which 4 are metadata");
        // Without the index, as before it has been built: the same notes.
        Connection::open(&path)
            .unwrap()
            .execute_batch("DROP INDEX idx_knowledge_note_meta_row")
            .unwrap();
        run(&Connection::open(&path).unwrap());
    }

    #[test]
    fn exact_and_prefix_titles_come_first_for_common_words() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        let vault = synthetic_vault(&c, "/big", 1_500, 1);
        for (note, title) in [(700, "common filler"), (900, "common filler zz"), (3, "aaa common filler")] {
            let id = format!("{vault}-{note}");
            c.execute("UPDATE knowledge_notes SET title=?2 WHERE id=?1", params![id, title])
                .unwrap();
            c.execute("UPDATE knowledge_fts SET title=?2 WHERE note_id=?1", params![id, title])
                .unwrap();
        }
        for limits in [None, Some(SMALL_LIMITS)] {
            let (hits, _) = read_with(limits, || {
                lexical(&c, &vault, &text_query("Common Filler")).unwrap()
            });
            let first: Vec<&str> = hits.iter().take(2).map(|hit| hit.title.as_str()).collect();
            assert_eq!(first, ["common filler", "common filler zz"]);
            assert!(hits.iter().any(|hit| hit.title == "aaa common filler"));
        }
    }

    #[test]
    fn words_are_folded_like_the_index_folds_them() {
        let c = Connection::open_in_memory().unwrap();
        let word = |text: &str, prefix| Word {
            text: text.into(),
            prefix,
        };
        let has_word = |text: &str, word: &Word| has_word(&c, text, word).unwrap();
        assert!(has_word("Un CAF\u{c9} noir", &word("cafe", false)));
        assert!(has_word("snake_case-name", &word("case", false)));
        assert!(has_word("neuroscience", &word("neuro", true)));
        assert!(!has_word("neuroscience", &word("neuro", false)));
        assert!(!has_word("aneuro", &word("neuro", true)));
    }

    #[test]
    fn row_reads_and_filters_use_their_keys() {
        let c = crate::db::Database::open(":memory:").unwrap().conn;
        c.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_tags_name_nocase ON tags(tag_name COLLATE NOCASE, note_id)",
        )
        .unwrap();
        let plan = |sql: &str| -> String {
            let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let unbound = vec![rusqlite::types::Value::Null; stmt.parameter_count()];
            stmt.query_map(rusqlite::params_from_iter(unbound), |r| r.get::<_, String>(3))
                .unwrap()
                .map(|row| row.unwrap())
                .collect::<Vec<_>>()
                .join("; ")
        };
        // A rowid range on the index, not a scan of all of it.
        for sql in [SAMPLE_SQL, WINDOW_ROWS_SQL] {
            let plan = plan(sql);
            assert!(plan.contains("VIRTUAL TABLE INDEX") && plan.contains(":>"), "{sql}: {plan}");
            assert!(!plan.contains("TEMP B-TREE"), "{sql}: {plan}");
        }
        let rare = plan(RARE_ROWS_SQL);
        assert!(rare.contains("VIRTUAL TABLE INDEX 0:M"), "{rare}");
        let filter = plan(&build_dynamic_sql(ROW_FILTER_SQL, Some(4), 0));
        assert!(filter.contains("SEARCH n "), "{filter}");
        let blocks = plan(NOTE_BLOCKS_SQL);
        assert!(blocks.contains("knowledge_blocks_note"), "{blocks}");
        let meta = plan(META_ROW_SQL);
        assert!(meta.contains("SEARCH knowledge_note_meta"), "{meta}");
        let unlisted = plan(UNLISTED_ROWS_SQL);
        assert!(unlisted.contains("knowledge_blocks_note"), "{unlisted}");
        let tagged = plan(TAGGED_NOTES_SQL);
        assert!(tagged.contains("idx_tags_name_nocase (tag_name=?"), "{tagged}");
        let folder = plan(FOLDER_NOTES_SQL);
        assert!(folder.contains("path>? AND path<?"), "{folder}");
        let rows = plan(NOTE_ROWS_SQL);
        assert!(rows.contains("knowledge_blocks_note"), "{rows}");
        assert!(rows.contains("VIRTUAL TABLE INDEX 0:="), "{rows}");
    }

    /// A database of several vaults with folders and tags, for comparing
    /// results; written once so two builds read the very same rows.
    fn comparison_database(path: &str) {
        let fresh = !std::path::Path::new(path).exists();
        let c = crate::db::Database::open(path).unwrap().conn;
        if !fresh {
            return;
        }
        const WORDS: [&str; 16] = [
            "amber", "basin", "cobalt", "delta", "ember", "fathom", "granite", "harbor",
            "isotope", "juniper", "kernel", "lattice", "meridian", "nebula", "orchard", "量子",
        ];
        for (root, count) in [("/a", 30_000u64), ("/b", 6_000), ("/c", 400)] {
            let vault = super::super::vault(&c, std::path::Path::new(root)).unwrap();
            c.execute_batch("BEGIN").unwrap();
            for i in 0..count {
                let pick = |k: u64| {
                    let mut z = (i * 31 + k).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                    z = (z ^ (z >> 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    WORDS[((z >> 33) % 16) as usize]
                };
                let id = format!("{root}{i:06}");
                let path = format!("{root}/f{}/n{i:06}.md", i % 7);
                let title = format!("{} {} {i}", pick(1), pick(2));
                c.prepare_cached("INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES(?1,?2,?3,?4,'h')")
                    .unwrap()
                    .execute(params![id, vault, path, title])
                    .unwrap();
                c.prepare_cached("INSERT OR IGNORE INTO notes(id,title,path) VALUES(?1,?2,?1)")
                    .unwrap()
                    .execute(params![path, title])
                    .unwrap();
                if i % 3 == 0 {
                    c.prepare_cached("INSERT OR IGNORE INTO tags(tag_name,note_id) VALUES(?1,?2)")
                        .unwrap()
                        .execute(params![format!("t{}", i % 40), path])
                        .unwrap();
                }
                if i % 50 == 0 {
                    c.prepare_cached("INSERT OR IGNORE INTO aliases(alias,note_id) VALUES(?1,?2)")
                        .unwrap()
                        .execute(params![format!("{} nickname {i}", pick(3)), path])
                        .unwrap();
                }
                for b in 0..3u64 {
                    let text = format!(
                        "{} {} {}ra {} topic{} {}",
                        pick(10 + b), pick(20 + b), pick(30 + b), pick(40 + b), i % 500, if i % 997 == 3 { "needle" } else { "" }
                    );
                    c.prepare_cached("INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES(?1,?2,?3,?4)")
                        .unwrap()
                        .execute(params![format!("{id}-{b}"), id, title, text])
                        .unwrap();
                    c.prepare_cached(
                        "INSERT INTO knowledge_blocks(id,note_id,text,kind,heading_path,hash,ordinal,start_line,end_line,fts_rowid)
                         VALUES(?1,?2,?3,?4,'[]','h',?5,1,1,?6)",
                    )
                    .unwrap()
                    .execute(params![format!("{id}-{b}"), id, text, if b == 0 { "heading" } else { "paragraph" }, b, c.last_insert_rowid()])
                    .unwrap();
                }
                c.prepare_cached("INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES('__meta__',?1,?2,'')")
                    .unwrap()
                    .execute(params![id, title])
                    .unwrap();
                c.prepare_cached("INSERT INTO knowledge_note_meta(note_id,fts_rowid) VALUES(?1,?2)")
                    .unwrap()
                    .execute(params![id, c.last_insert_rowid()])
                    .unwrap();
            }
            c.execute_batch("COMMIT").unwrap();
        }
    }

    /// Words, a tag and a folder that sit together late in the index, and a
    /// vault stored after another one, as folder-by-folder indexing leaves them.
    fn clustered_database(path: &str) {
        let fresh = !std::path::Path::new(path).exists();
        let c = crate::db::Database::open(path).unwrap().conn;
        if !fresh {
            return;
        }
        let first = synthetic_vault(&c, "/first", 300_000, 1);
        let late = synthetic_vault(&c, "/late", 200_000, 1);
        let run = |sql: &str, vault: &str| {
            c.execute(sql, [vault]).unwrap();
        };
        run(
            "UPDATE knowledge_notes SET path=replace(path,'/first/','/first/late/')
             WHERE vault_id=?1 AND title>='Note 0120000'",
            &first,
        );
        // `journal` only in that folder, `zephyr` only in the later vault.
        run(
            "UPDATE knowledge_fts SET text=text||' journal' WHERE rowid IN (
                 SELECT b.fts_rowid FROM knowledge_notes n JOIN knowledge_blocks b ON b.note_id=n.id
                 WHERE n.vault_id=?1 AND n.title>='Note 0120000')",
            &first,
        );
        run(
            "UPDATE knowledge_fts SET text=text||' zephyr' WHERE rowid IN (
                 SELECT b.fts_rowid FROM knowledge_notes n JOIN knowledge_blocks b ON b.note_id=n.id
                 WHERE n.vault_id=?1)",
            &late,
        );
        c.execute(
            "INSERT OR IGNORE INTO notes(id,title,path) SELECT path,title,path FROM knowledge_notes",
            [],
        )
        .unwrap();
        // A large late tag, a large thin one and a small one.
        for (tag, filter) in [
            ("late", "title>='Note 0200000'"),
            ("thin", "title>='Note 0200000' AND title LIKE '%0'"),
            ("small", "title>='Note 0200000' AND title LIKE '%00'"),
        ] {
            run(
                &format!(
                    "INSERT INTO tags(note_id,tag_name)
                     SELECT path,'{tag}' FROM knowledge_notes WHERE vault_id=?1 AND {filter}"
                ),
                &first,
            );
        }
    }

    const CLUSTERED: [Case; 15] = [
        ("clustered", "/first", "common", None, None),
        ("clustered", "/first", "journal", None, None),
        ("clustered", "/first", "common journal", None, None),
        ("clustered", "/first", "journal", None, Some("/first/late")),
        ("clustered", "/first", "common", None, Some("/first/late")),
        ("clustered", "/first", "common", Some("late"), None),
        ("clustered", "/first", "common", Some("thin"), None),
        ("clustered", "/first", "journal", Some("thin"), None),
        ("clustered", "/first", "common", Some("small"), None),
        ("clustered", "/first", "comm fill", None, None),
        ("clustered", "/first", "zephyr", None, None),
        ("clustered", "/late", "common", None, None),
        ("clustered", "/late", "zephyr", None, None),
        ("clustered", "/late", "zephyr common", None, None),
        ("clustered", "/late", "journal", None, None),
    ];

    /// (label, vault root suffix, text, tag, folder)
    type Case = (&'static str, &'static str, &'static str, Option<&'static str>, Option<&'static str>);

    const BENCH_QUERIES: [&str; 8] = [
        "a", "pr", "amber", "granite harbor", "cobaltrato", "meeting notes", "量子", "topic42",
    ];

    const COMPARED: [&str; 36] = [
        "zzzznotfound", "basin", "quartz", "zephyr", "journal", "amberra", "amberto", "kernelmi",
        "prismralen", "topic1234", "amber basin", "quartz relayra", "signalmi tundra",
        "historyto journalra", "alias 30", "am", "qu", "ze", "amberr", "gran harb", "z",
        "meeting notes 3", "a long title", "launch plan", "see compare", "\"granite harbor\"",
        "量子コンピュータ", "コンピュータ", "🚀 launch", "Meeting Notes 0", "amber archive 3815",
        "details", "the", "cobaltrato amber", "amber meridianraramimi", "nickname",
    ];

    const MULTI: [Case; 22] = [
        ("multi", "/a", "amber", None, None),
        ("multi", "/a", "am", None, None),
        ("multi", "/a", "amber basin", None, None),
        ("multi", "/a", "amber basin cobalt", None, None),
        ("multi", "/a", "needle", None, None),
        ("multi", "/a", "needle amber", None, None),
        ("multi", "/a", "topic42", None, None),
        ("multi", "/a", "amberra", None, None),
        ("multi", "/a", "量子", None, None),
        ("multi", "/a", "nickname", None, None),
        ("multi", "/a", "amber", Some("t6"), None),
        ("multi", "/a", "topic12 amber", Some("t12"), None),
        ("multi", "/a", "", Some("t6"), None),
        ("multi", "/a", "amber", None, Some("/a/f3")),
        ("multi", "/a", "am", None, Some("/a/f3")),
        ("multi", "/a", "needle", None, Some("/a/f3")),
        ("multi", "/a", "amber", Some("t6"), Some("/a/f3")),
        ("multi", "/b", "amber", None, None),
        ("multi", "/b", "gr", None, Some("/b/f1")),
        ("multi", "/b", "needle", None, None),
        ("multi", "/c", "amber", None, None),
        ("multi", "/c", "am ba", None, None),
    ];

    /// A finished database opened for reading only, set up like the app's.
    fn read_only(path: &str) -> Connection {
        let c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        c.execute_batch("PRAGMA cache_size=-4096; PRAGMA mmap_size=134217728;").unwrap();
        c
    }

    /// One backlinks, graph or topics call of a fresh process, then again:
    /// `PRISM_APP_DB` the database, `PRISM_APP_STEP` which call,
    /// `PRISM_APP_PATH` the note it is for.
    #[test]
    #[ignore = "needs a benchmark database; set PRISM_APP_DB"]
    fn app_cold_probe() {
        let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
        let c = read_only(&env("PRISM_APP_DB"));
        let (step, path) = (env("PRISM_APP_STEP"), env("PRISM_APP_PATH"));
        let (vault, root): (String, String) = c
            .query_row("SELECT id,root FROM knowledge_vaults LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        let root = std::path::PathBuf::from(root);
        let call = || {
            crate::engine::laps::take();
            let (count, ms) = timed(|| match step.as_str() {
                "backlinks" => backlinks(&c, &vault, &path).unwrap().len(),
                "topics" => crate::db::get_topic_groups(&c).unwrap().len(),
                _ => crate::graph_api::get_graph_neighborhood_impl(
                    &c, &vault, &root, None, Some(path.clone()), None, Some(300), Some(false),
                )
                .unwrap()
                .nodes
                .len(),
            });
            let stages: Vec<String> = crate::engine::laps::take()
                .iter()
                .map(|(name, ms)| format!("{name}={ms:.0}"))
                .collect();
            (count, ms, stages.join(" "))
        };
        let (count, first, stages) = call();
        println!("COLD [{step}] count={count} first={first:.0} | {stages}");
        let mut again = [call(), call(), call()];
        again.sort_by(|a, b| a.1.total_cmp(&b.1));
        println!("WARM [{step}] median={:.0} | {}", again[1].1, again[1].2);
    }

    /// Repeated searches as the app makes them: a new connection for every
    /// call, then one connection kept: `PRISM_POOL_DB` the database.
    #[test]
    #[ignore = "needs a benchmark database; set PRISM_POOL_DB"]
    fn connection_probe() {
        let path = std::env::var("PRISM_POOL_DB").expect("set PRISM_POOL_DB");
        let kept = crate::db::Database::open(&path).unwrap().conn;
        let vault: String = kept
            .query_row("SELECT id FROM knowledge_vaults LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let median = |mut times: Vec<f64>| {
            times.sort_by(f64::total_cmp);
            times[times.len() / 2]
        };
        let opening = (0..9).map(|_| timed(|| crate::db::Database::open(&path).unwrap()).1).collect();
        println!("open alone: {:.1} ms", median(opening));
        for text in BENCH_QUERIES.iter().chain(&["history of circuits"]) {
            let query = SearchQuery { text: (*text).into(), limit: 50, ..Default::default() };
            lexical(&kept, &vault, &query).unwrap();
            let mut stages = String::new();
            let fresh = (0..7)
                .map(|_| {
                    crate::engine::laps::take();
                    let (_, ms) = timed(|| {
                        let c = crate::db::Database::open(&path).unwrap().conn;
                        lexical(&c, &vault, &query).unwrap()
                    });
                    stages = crate::engine::laps::take()
                        .iter()
                        .map(|(name, ms)| format!("{name}={ms:.0}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    ms
                })
                .collect();
            // And with a page cache of each size, in KiB.
            let sized: Vec<String> = [4096, 16384, 65536]
                .iter()
                .map(|kib| {
                    kept.execute_batch(&format!("PRAGMA cache_size=-{kib}")).unwrap();
                    lexical(&kept, &vault, &query).unwrap();
                    let times = (0..7)
                        .map(|_| timed(|| lexical(&kept, &vault, &query).unwrap()).1)
                        .collect();
                    format!("{}MB {:.0}", kib / 1024, median(times))
                })
                .collect();
            println!(
                "[{text}] new connection {:.0} ms, kept: {} | {stages}",
                median(fresh),
                sized.join(", ")
            );
        }
    }

    /// One query of a fresh process, for timing with the database out of the
    /// file cache: `PRISM_SEARCH_COLD` is the database, `PRISM_SEARCH_QUERY`
    /// the text, `PRISM_SEARCH_RUNS` how often it is asked again.
    #[test]
    #[ignore = "needs a benchmark database; set PRISM_SEARCH_COLD"]
    fn search_cold_probe() {
        let c = read_only(&std::env::var("PRISM_SEARCH_COLD").expect("set PRISM_SEARCH_COLD"));
        let text = std::env::var("PRISM_SEARCH_QUERY").expect("set PRISM_SEARCH_QUERY");
        let runs = std::env::var("PRISM_SEARCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        let (vault, opened) = timed(|| {
            c.query_row("SELECT id FROM knowledge_vaults LIMIT 1", [], |r| r.get::<_, String>(0))
                .unwrap()
        });
        let query = SearchQuery { text: text.clone(), limit: 50, ..Default::default() };
        let ask = || {
            crate::engine::laps::take();
            let (hits, ms) = timed(|| lexical(&c, &vault, &query).unwrap());
            let stages: Vec<String> = crate::engine::laps::take()
                .iter()
                .map(|(name, ms)| format!("{name}={ms:.0}"))
                .collect();
            (hits.len(), ms, stages.join(" "))
        };
        let (hits, first, stages) = ask();
        println!("COLD [{text}] hits={hits} open={opened:.0} first={first:.0} | {stages}");
        let mut again: Vec<(usize, f64, String)> = (0..runs).map(|_| ask()).collect();
        again.sort_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((_, ms, stages)) = again.get(again.len() / 2) {
            println!("WARM [{text}] median={ms:.0} | {stages}");
        }
    }

    /// Times every query and writes its first 20 results, one line per query.
    /// `PRISM_SEARCH_DB` is the finished benchmark database,
    /// `PRISM_SEARCH_MULTI` a path for the several-vault one,
    /// `PRISM_SEARCH_OUT` the report.
    #[test]
    #[ignore = "needs a benchmark database; set PRISM_SEARCH_DB"]
    fn search_profile_on_a_database() {
        use std::io::Write;
        let env = |name: &str| std::env::var(name).ok();
        let mut out = std::fs::File::create(env("PRISM_SEARCH_OUT").expect("set PRISM_SEARCH_OUT")).unwrap();
        let mut run = |c: &Connection, label: &str, vault: &str, q: &SearchQuery, profile: bool| {
            crate::engine::laps::take();
            let (hits, first) = timed(|| lexical(c, vault, q).unwrap());
            let laps = crate::engine::laps::take();
            let mut times: Vec<f64> = (0..if profile { 9 } else { 1 })
                .map(|_| timed(|| lexical(c, vault, q).unwrap()).1)
                .collect();
            times.sort_by(f64::total_cmp);
            crate::engine::laps::take();
            let fts = fts_query(&q.text);
            let matches: i64 = if fts.is_empty() {
                0
            } else {
                c.query_row(&fts_sql(c, vault, "SELECT count(*) FROM knowledge_fts f WHERE knowledge_fts MATCH ?1").unwrap(), [&fts], |r| r.get(0))
                    .unwrap()
            };
            if profile {
                let stages: Vec<String> = laps.iter().map(|(name, ms)| format!("{name}={ms:.1}")).collect();
                println!(
                    "PROFILE [{}] matches={matches} hits={} first={first:.1} median={:.1} max={:.1} | {}",
                    q.text, hits.len(), times[times.len() / 2], times[times.len() - 1], stages.join(" ")
                );
            }
            let top: Vec<String> = hits
                .iter()
                .take(20)
                .map(|h| {
                    format!(
                        "{}|{}|{}|{}",
                        h.title,
                        h.path,
                        h.match_kind.as_deref().unwrap_or(""),
                        h.block_id.as_deref().unwrap_or("")
                    )
                })
                .collect();
            writeln!(
                out,
                "{}",
                serde_json::json!({"label": label, "text": q.text, "tag": q.tag, "folder": q.folder,
                    "matches": matches, "total": hits.len(), "top": top})
            )
            .unwrap();
        };
        let query = |text: &str, tag: Option<&str>, folder: Option<&str>| SearchQuery {
            text: text.into(),
            tag: tag.map(str::to_string),
            folder: folder.map(str::to_string),
            limit: 50,
            ..Default::default()
        };
        if let Some(path) = env("PRISM_SEARCH_DB") {
            let c = crate::db::Database::open(&path).unwrap().conn;
            let vault: String = c
                .query_row("SELECT id FROM knowledge_vaults LIMIT 1", [], |r| r.get(0))
                .unwrap();
            for text in BENCH_QUERIES {
                run(&c, "bench", &vault, &query(text, None, None), true);
            }
            for text in COMPARED {
                run(&c, "generated", &vault, &query(text, None, None), env("PRISM_SEARCH_ALL").is_some());
            }
            // More queries to compare, separated by semicolons.
            for text in env("PRISM_SEARCH_EXTRA").iter().flat_map(|more| more.split(';')) {
                run(&c, "extra", &vault, &query(text, None, None), true);
            }
            for (text, tag) in [("amber", "topic42"), ("", "topic42"), ("details", "topic7"), ("a", "topic7")] {
                run(&c, "tag", &vault, &query(text, Some(tag), None), false);
            }
        }
        if let Some(path) = env("PRISM_SEARCH_CLUSTERED") {
            clustered_database(&path);
            let c = crate::db::Database::open(&path).unwrap().conn;
            for (label, root, text, tag, folder) in CLUSTERED {
                let vault: String = c
                    .query_row("SELECT id FROM knowledge_vaults WHERE root LIKE '%' || ?1", [&root[1..]], |r| r.get(0))
                    .unwrap();
                run(&c, label, &vault, &query(text, tag, folder), true);
            }
        }
        if let Some(path) = env("PRISM_SEARCH_MULTI") {
            comparison_database(&path);
            let c = crate::db::Database::open(&path).unwrap().conn;
            for (label, root, text, tag, folder) in MULTI {
                let vault: String = c
                    .query_row("SELECT vault_id FROM knowledge_notes WHERE path>=?1||'/' AND path<?1||'0' LIMIT 1", [root], |r| r.get(0))
                    .unwrap();
                run(&c, label, &vault, &query(text, tag, folder), false);
            }
        }
    }
}
