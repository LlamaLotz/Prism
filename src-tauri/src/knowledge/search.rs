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
    /// True when a very broad query was ranked over a bounded candidate set.
    #[serde(default)]
    pub truncated: bool,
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
    let tag_sql = if tag.is_some() {
        " AND EXISTS(SELECT 1 FROM tags t WHERE t.note_id=n.path AND lower(trim(ltrim(t.tag_name,'@# ')))=?4)"
    } else {
        ""
    };
    let sql = format!(
        "SELECT n.id,n.title FROM knowledge_notes n
         WHERE n.path=?1 AND n.vault_id=?2 AND n.deleted=0
           AND (?3 IS NULL OR instr(n.path,rtrim(?3,'/')||'/')=1){tag_sql}"
    );
    let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
    let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&path, &vault, &q.folder];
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

const MAX_FTS_MATCHES: i64 = 20_000;
const BROAD_CANDIDATE_BLOCKS: i64 = 4_000;

pub fn lexical(c: &Connection, vault: &str, q: &SearchQuery) -> Result<Vec<SearchHit>, String> {
    lexical_with_meta(c, vault, q).map(|(hits, _)| hits)
}

/// Lexical search plus whether a very broad query was bounded to the newest
/// candidate matches instead of ranking every match in the index.
pub(crate) fn lexical_with_meta(
    c: &Connection,
    vault: &str,
    q: &SearchQuery,
) -> Result<(Vec<SearchHit>, bool), String> {
    let tag_normalized = q
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|tag| !tag.trim_matches(['@', '#', ' ']).is_empty())
        .map(|_| normalized_tag(q.tag.as_deref().unwrap_or("")));
    if q.text.trim().is_empty() {
        let Some(tag) = tag_normalized else {
            return Ok((vec![], false));
        };
        if !super::table_exists(c, "tags") {
            return Ok((vec![], false));
        }
        let mut stmt = c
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
                   AND (?3 IS NULL OR instr(n.path,rtrim(?3,'/')||'/')=1)
                 GROUP BY n.id ORDER BY n.title COLLATE NOCASE,n.id LIMIT 1000",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![vault, tag, q.folder], |r| {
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
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        return Ok((rows, false));
    }
    let tokens = sanitize_tokens(&q.text);
    if tokens.is_empty() {
        return Ok((vec![], false));
    }
    if tag_normalized.is_some() && !super::table_exists(c, "tags") {
        return Ok((vec![], false));
    }
    let fts = fts_query(&q.text);
    // Broad queries (e.g. one very common word) could match hundreds of
    // thousands of blocks; ranking all of them is seconds of work at 1M notes.
    // Probe with a capped count and fall back to a bounded newest-candidate
    // ranking when the match set is huge.
    let probed_matches: i64 = c
        .query_row(
            "SELECT count(*) FROM (SELECT 1 FROM knowledge_fts WHERE knowledge_fts MATCH ?1 LIMIT ?2)",
            params![fts, MAX_FTS_MATCHES + 1],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let broad_query = probed_matches > MAX_FTS_MATCHES;
    let root: Option<String> = c
        .query_row(
            "SELECT root FROM knowledge_vaults WHERE id=?1",
            [vault],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let mut candidates: HashMap<String, RankedHit> = HashMap::new();

    // 1. Prefix FTS5 hits over title, breadcrumb-prefixed block text and the
    // synthetic metadata row.
    {
        let clause = if tag_normalized.is_some() {
            tag_clause("n", 4)
        } else {
            String::new()
        };
        let sql = if broad_query {
            format!(
                "WITH bounded AS MATERIALIZED (
                   SELECT rowid AS rid, note_id, block_id, title
                   FROM knowledge_fts
                   WHERE knowledge_fts MATCH ?1
                   ORDER BY rowid DESC
                   LIMIT {limit}
                 ), matches AS MATERIALIZED (
                   SELECT f.note_id AS note_id, f.block_id AS block_id, n.path AS path, n.title AS title,
                          0.0 AS relevance,
                          COALESCE(b.kind,'meta') AS kind,
                          COALESCE(b.heading_path,'[]') AS heading_path,
                          COALESCE(b.anchor,'') AS anchor,
                          COALESCE(b.text,'') AS body
                   FROM bounded f
                   JOIN knowledge_notes n ON n.id=f.note_id
                   LEFT JOIN knowledge_blocks b ON b.id=f.block_id AND b.deleted=0
                   WHERE n.vault_id=?2 AND n.deleted=0
                     AND (?3 IS NULL OR instr(n.path,rtrim(?3,'/')||'/')=1){clause}
                 ), ranked AS (
                   SELECT *, row_number() OVER (PARTITION BY note_id ORDER BY relevance, COALESCE(block_id,'')) AS block_rank
                   FROM matches
                 )
                 SELECT note_id,block_id,path,title,relevance,kind,heading_path,anchor,body
                 FROM ranked WHERE block_rank=1 ORDER BY relevance, note_id LIMIT 1000",
                limit = BROAD_CANDIDATE_BLOCKS
            )
        } else {
            format!(
                "WITH matches AS MATERIALIZED (
                   SELECT f.note_id AS note_id, f.block_id AS block_id, n.path AS path, n.title AS title,
                          bm25(knowledge_fts,0,0,3,1) AS relevance,
                          COALESCE(b.kind,'meta') AS kind,
                          COALESCE(b.heading_path,'[]') AS heading_path,
                          COALESCE(b.anchor,'') AS anchor,
                          COALESCE(b.text,'') AS body
                   FROM knowledge_fts f
                   JOIN knowledge_notes n ON n.id=f.note_id
                   LEFT JOIN knowledge_blocks b ON b.id=f.block_id AND b.deleted=0
                   WHERE knowledge_fts MATCH ?1 AND n.vault_id=?2 AND n.deleted=0
                     AND (?3 IS NULL OR instr(n.path,rtrim(?3,'/')||'/')=1){clause}
                 ), ranked AS (
                   SELECT *, row_number() OVER (PARTITION BY note_id ORDER BY relevance, COALESCE(block_id,'')) AS block_rank
                   FROM matches
                 )
                 SELECT note_id,block_id,path,title,relevance,kind,heading_path,anchor,body
                 FROM ranked WHERE block_rank=1 ORDER BY relevance, note_id LIMIT 1000"
            )
        };
        let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
        let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&fts, &vault, &q.folder];
        if let Some(tag) = &tag_normalized {
            params_vec.push(tag);
        }
        let rows = stmt
            .query_map(params_vec.as_slice(), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, f64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(8)?,
                ))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        for (note_id, block_id, path, title, relevance, kind, heading_path, body) in rows {
            let breadcrumb = super::heading_breadcrumb(&heading_path);
            let mut base = if matches_all_tokens(&title, &tokens) {
                make_hit(
                    note_id,
                    path,
                    title.clone(),
                    None,
                    None,
                    title,
                    "title",
                    WEIGHT_TITLE,
                    Some(relevance),
                )
            } else if kind == "meta" {
                let folder = root
                    .as_deref()
                    .map(|root| super::folder_segments(root, &path).join(" > "))
                    .unwrap_or_default();
                let snippet = if folder.is_empty() {
                    title.clone()
                } else {
                    folder
                };
                make_hit(
                    note_id,
                    path,
                    title,
                    None,
                    None,
                    snippet,
                    "content",
                    WEIGHT_CONTENT,
                    Some(relevance),
                )
            } else if kind == "heading" {
                let label = if breadcrumb.is_empty() {
                    strip_heading_marks(&body).to_string()
                } else {
                    breadcrumb
                };
                make_hit(
                    note_id,
                    path,
                    title,
                    block_id,
                    (!label.is_empty()).then_some(label.clone()),
                    label,
                    "heading",
                    WEIGHT_HEADING,
                    Some(relevance),
                )
            } else {
                let heading = (!breadcrumb.is_empty()).then_some(breadcrumb);
                make_hit(
                    note_id,
                    path,
                    title,
                    block_id,
                    heading,
                    excerpt_tokens(&body, 36),
                    "content",
                    WEIGHT_CONTENT,
                    Some(relevance),
                )
            };
            base.bm25 = Some(relevance);
            merge_hit(&mut candidates, base);
        }
    }

    // 2. Fast exact/prefix alias lookup.
    if super::table_exists(c, "aliases") {
        // Necessary substring prefilter in SQL so the Rust matcher only sees
        // candidate aliases; non-ASCII tokens keep the in-memory Unicode fold.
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
               AND (?2 IS NULL OR instr(n.path,rtrim(?2,'/')||'/')=1){alias_filters}{clause}
             ORDER BY n.id, a.alias COLLATE NOCASE"
        );
        let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
        let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&vault, &q.folder];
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
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        for (note_id, path, title, alias) in rows {
            if candidates
                .get(&note_id)
                .is_some_and(|existing| existing.weight >= WEIGHT_ALIAS)
            {
                continue;
            }
            if matches_all_tokens(&alias, &tokens) {
                merge_hit(
                    &mut candidates,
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

    // 3. Fast tag lookup (without requiring an `@` prefix in the query).
    if super::table_exists(c, "tags") {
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
               AND (?2 IS NULL OR instr(n.path,rtrim(?2,'/')||'/')=1){tag_filters}{clause}
             ORDER BY n.id, t.tag_name COLLATE NOCASE"
        );
        let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
        let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&vault, &q.folder];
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
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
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
            if matches_all_tokens(&clean, &tokens) {
                merge_hit(
                    &mut candidates,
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

    // Heading and anchor queries only need to inspect notes already surfaced by
    // FTS/alias/tag that are not already outranked by a stronger match; this
    // keeps full-vault heading scans out of the hot path.
    let candidate_ids: Vec<String> = candidates
        .iter()
        .filter(|(_, ranked)| ranked.weight < WEIGHT_HEADING)
        .map(|(note_id, _)| note_id.clone())
        .collect();
    if !candidate_ids.is_empty() {
        let ids_json = serde_json::to_string(&candidate_ids).map_err(|e| e.to_string())?;

        // 4. Heading match: heading block breadcrumb/text contains all tokens.
        {
            // A heading can only match when every token occurs in its heading
            // path or text; filter in SQL before the Rust token check.
            let mut heading_filters = String::new();
            let mut heading_params: Vec<String> = Vec::new();
            for token in &tokens {
                if token.is_ascii() {
                    heading_filters.push_str(&format!(
                        " AND instr(lower(coalesce(b.heading_path,'') || ' ' || b.text), ?{}) > 0",
                        4 + heading_params.len()
                    ));
                    heading_params.push(token.to_ascii_lowercase());
                }
            }
            let tag_placeholder = 4 + heading_params.len();
            let clause = if tag_normalized.is_some() {
                tag_clause("n", tag_placeholder)
            } else {
                String::new()
            };
            let sql = format!(
                "SELECT n.id,n.path,n.title,b.id,b.text,b.heading_path
                 FROM json_each(?2) AS ids
                 CROSS JOIN knowledge_blocks b ON b.note_id=ids.value
                 CROSS JOIN knowledge_notes n ON n.id=b.note_id
                 WHERE n.vault_id=?1 AND n.deleted=0 AND b.deleted=0 AND b.kind='heading'
                   AND (?3 IS NULL OR instr(n.path,rtrim(?3,'/')||'/')=1){heading_filters}{clause}
                 ORDER BY n.id, b.ordinal"
            );
            let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
            let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&vault, &ids_json, &q.folder];
            for token in &heading_params {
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
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            for (note_id, path, title, heading_block_id, text, heading_path) in rows {
                let breadcrumb = super::heading_breadcrumb(&heading_path);
                let label = if breadcrumb.is_empty() {
                    strip_heading_marks(&text).to_string()
                } else {
                    breadcrumb
                };
                if matches_all_tokens(&label, &tokens)
                    || matches_all_tokens(strip_heading_marks(&text), &tokens)
                {
                    merge_hit(
                        &mut candidates,
                        make_hit(
                            note_id,
                            path,
                            title,
                            Some(heading_block_id),
                            Some(label.clone()),
                            label,
                            "heading",
                            WEIGHT_HEADING,
                            Some(WEIGHT_HEADING),
                        ),
                    );
                }
            }
        }

        // 5. Explicit block anchor match (`^anchor` queries and plain anchors).
        {
            let caret_tokens: Vec<&String> =
                tokens.iter().filter(|token| token.starts_with('^')).collect();
            // Without caret tokens an anchor must contain every query token;
            // filter in SQL before the Rust check.
            let mut anchor_filters = String::new();
            let mut anchor_params: Vec<String> = Vec::new();
            if caret_tokens.is_empty() {
                for token in &tokens {
                    if token.is_ascii() {
                        anchor_filters.push_str(&format!(
                            " AND instr(lower(b.anchor), ?{}) > 0",
                            4 + anchor_params.len()
                        ));
                        anchor_params.push(token.to_ascii_lowercase());
                    }
                }
            }
            let tag_placeholder = 4 + anchor_params.len();
            let clause = if tag_normalized.is_some() {
                tag_clause("n", tag_placeholder)
            } else {
                String::new()
            };
            let sql = format!(
                "SELECT n.id,n.path,n.title,b.id,b.text,b.heading_path,b.anchor
                 FROM json_each(?2) AS ids
                 CROSS JOIN knowledge_blocks b ON b.note_id=ids.value
                 CROSS JOIN knowledge_notes n ON n.id=b.note_id
                 WHERE n.vault_id=?1 AND n.deleted=0 AND b.deleted=0
                   AND b.anchor IS NOT NULL AND trim(b.anchor)!=''
                   AND (?3 IS NULL OR instr(n.path,rtrim(?3,'/')||'/')=1){anchor_filters}{clause}
                 ORDER BY n.id, b.ordinal"
            );
            let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
            let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&vault, &ids_json, &q.folder];
            for token in &anchor_params {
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
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            for (note_id, path, title, block_id, body, heading_path, anchor) in rows {
                let breadcrumb = super::heading_breadcrumb(&heading_path);
                let indexed = super::indexed_block_text(&heading_path, &body);
                let anchor_matches = if caret_tokens.is_empty() {
                    matches_all_tokens(&anchor, &tokens)
                } else {
                    caret_tokens.iter().all(|token| token_matches_any_word(&anchor, token))
                        && tokens
                            .iter()
                            .filter(|token| !token.starts_with('^'))
                            .all(|token| {
                                token_matches_any_word(&anchor, token)
                                    || matches_all_tokens(&indexed, std::slice::from_ref(token))
                            })
                };
                if anchor_matches {
                    let heading = (!breadcrumb.is_empty()).then_some(breadcrumb);
                    let snippet = {
                        let excerpt = excerpt_tokens(&body, 36);
                        if excerpt.is_empty() {
                            format!("^{anchor}")
                        } else {
                            excerpt
                        }
                    };
                    merge_hit(
                        &mut candidates,
                        make_hit(
                            note_id,
                            path,
                            title,
                            Some(block_id),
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
    }

    let mut ranked: Vec<RankedHit> = candidates.into_values().collect();
    ranked.sort_by(|a, b| {
        b.weight
            .total_cmp(&a.weight)
            .then_with(|| match (a.bm25, b.bm25) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Greater,
                (None, Some(_)) => std::cmp::Ordering::Less,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| {
                a.hit
                    .title
                    .to_lowercase()
                    .cmp(&b.hit.title.to_lowercase())
            })
            .then_with(|| a.hit.note_id.cmp(&b.hit.note_id))
    });
    ranked.truncate(1000);
    Ok((
        ranked
            .into_iter()
            .map(|ranked| {
                let mut hit = ranked.hit;
                if hit.lexical.is_none() {
                    hit.lexical = Some(ranked.weight);
                }
                hit
            })
            .collect(),
        broad_query,
    ))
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
        let c = crate::db::init_db(&app)?;
        if !["", "lexical", "semantic", "hybrid"].contains(&query.mode.as_str()) {
            return Err("Unsupported search mode".into());
        }
        let (lex, lex_truncated) = lexical_with_meta(&c, &scope.vault_id, &query)?;
        let mut sem = vec![];
        let mut degraded = if lex_truncated {
            Some("Broad query: showing the newest matching notes. Add a word to narrow results.".to_string())
        } else {
            None
        };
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
                let _lock = crate::embed_guard(&state);
                match engine.search_text(&query.text, 1000) {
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
            truncated: lex_truncated && query.mode != "semantic",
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
pub fn get_relations(app: tauri::AppHandle, query: RelationQuery) -> Result<Vec<Relation>, String> {
    let scope = super::current(&app)?;
    let c = crate::db::init_db(&app)?;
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

pub fn relations(c: &Connection, vault: &str, q: &RelationQuery) -> Result<Vec<Relation>, String> {
    let mut stmt=c.prepare("SELECT n.id,n.path,l.target_ref,l.target_anchor,l.source_block,n.updated_at FROM knowledge_edges l JOIN knowledge_notes n ON n.id=l.source WHERE n.vault_id=?1 AND n.deleted=0 ORDER BY n.id,l.target_ref").map_err(|e|e.to_string())?;
    let rows = stmt
        .query_map([vault], |r| {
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
    for row in rows {
        let (id, path, name, anchor, source_block, timestamp) = row.map_err(|e| e.to_string())?;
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
    for (kind,sql) in [("tag","SELECT n.id,t.tag_name,n.path FROM tags t JOIN knowledge_notes n ON n.path=t.note_id WHERE n.vault_id=?1 AND n.deleted=0"),("folder","SELECT id,path,path FROM knowledge_notes WHERE vault_id=?1 AND deleted=0")] {
 let mut st=c.prepare(sql).map_err(|e|e.to_string())?;let rows=st.query_map([vault],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).map_err(|e|e.to_string())?;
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
    fn large_graph_is_capped_with_truncation_metadata() {
        let c = Connection::open_in_memory().unwrap();
        super::super::schema::migrate(&c).unwrap();
        c.execute(
            "INSERT INTO knowledge_vaults(id,root) VALUES ('v','/vault')",
            [],
        )
        .unwrap();
        let total = FULL_GRAPH_MAX_NODES + 5;
        let mut notes = String::new();
        for i in 0..total {
            notes.push_str(&format!(
                "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,mtime_ns) VALUES ('n{i}','v','/vault/Note{i}.md','Note {i}','h',{i});"
            ));
        }
        c.execute_batch(&notes).unwrap();
        // Explicit links from the first 10 notes to each other.
        c.execute_batch(
            "INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) VALUES ('n0','b0','Note 1',1);
             INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) VALUES ('n0','b0','Note 2',2);
             INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) VALUES ('n1','b1','Note 2',1);
             INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) VALUES ('n2','b2','Note 0',1);",
        )
        .unwrap();
        let payload = graph(&c, "v").unwrap();
        assert!(payload.truncated);
        assert_eq!(payload.total_nodes, total);
        assert!(payload.nodes.len() <= CAPPED_GRAPH_MAX_NODES);
        assert!(payload.nodes.len() >= 10);
        assert_eq!(payload.total_links, 4);
        assert!(!payload.links.is_empty());
        // The most-connected notes are present in the overview.
        assert!(payload.nodes.iter().any(|n| n.title == "Note 0"));
        assert!(payload.nodes.iter().any(|n| n.title == "Note 2"));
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

/// Notes above this count switch from the full graph snapshot to a bounded,
/// truncated overview so the graph payload stays within renderer capacity.
const FULL_GRAPH_MAX_NODES: usize = 3_000;
const CAPPED_GRAPH_MAX_NODES: usize = 500;
const CAPPED_GRAPH_MAX_LINKS: usize = 6_000;
const TOP_CONNECTED_MAX: usize = 200;
const RANDOM_SAMPLE_POOL: usize = 4_000;
const RECENT_SAMPLE_POOL: usize = 1_000;

/// Compatibility projection consumed by both existing graph renderers.
/// Small vaults receive the complete content-free graph; large vaults receive
/// a bounded overview of the most-connected (then most-recent) notes with
/// `truncated = true` and the vault totals.
pub fn graph(c: &Connection, vault: &str) -> Result<crate::db::GraphPayload, String> {
    let total_nodes: i64 = c
        .query_row(
            "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND deleted=0",
            [vault],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let total_nodes = total_nodes.max(0) as usize;

    if total_nodes <= FULL_GRAPH_MAX_NODES {
        let mut stmt = c
            .prepare(
                "SELECT id,title,path FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 ORDER BY id",
            )
            .map_err(|e| e.to_string())?;
        let entries: Vec<(String, String, String)> = stmt
            .query_map([vault], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        let titles: HashMap<_, _> = entries
            .iter()
            .map(|(id, _, path)| (id.clone(), path.clone()))
            .collect();
        let nodes = entries
            .into_iter()
            .map(|(_, title, path)| crate::db::GraphNodeMeta {
                id: path,
                title,
                exists: true,
            })
            .collect();
        let mut stmt=c.prepare("SELECT e.source,e.target_ref FROM knowledge_edges e JOIN knowledge_notes n ON n.id=e.source WHERE n.vault_id=?1 AND n.deleted=0 ORDER BY e.source,e.target_ref").map_err(|e|e.to_string())?;
        let mut resolved = HashSet::new();
        {
            let mut stmt = c.prepare(
                "SELECT path FROM knowledge_notes WHERE vault_id=?1 AND deleted=0
                 UNION SELECT title FROM knowledge_notes WHERE vault_id=?1 AND deleted=0
                 UNION SELECT a.alias FROM aliases a JOIN knowledge_notes n ON n.path=a.note_id
                       WHERE n.vault_id=?1 AND n.deleted=0",
            ).map_err(|e| e.to_string())?;
            for row in stmt
                .query_map([vault], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
            {
                resolved.insert(row.map_err(|e| e.to_string())?.to_lowercase());
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut links = vec![];
        for row in stmt
            .query_map([vault], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?
        {
            let (id, target) = row.map_err(|e| e.to_string())?;
            if citation_target(&target) && !resolved.contains(&target.to_lowercase()) {
                continue;
            }
            if let Some(source) = titles.get(&id) {
                if seen.insert((source.clone(), target.clone())) {
                    links.push(crate::db::GraphLinkMeta {
                        source: source.clone(),
                        target,
                    });
                }
            }
        }
        let total_links = links.len();
        return Ok(crate::db::GraphPayload {
            nodes,
            links,
            truncated: false,
            total_nodes,
            total_links,
        });
    }

    // ---- Bounded overview path -------------------------------------------
    // Keep a bounded set of the most-connected notes, then fill the rest with a
    // deterministic folder-diverse sample (round-robin across folders) so the
    // graph/brain never collapses onto one folder or hemisphere, even when the
    // vault has no wiki-links at all.
    let root: String = c
        .query_row(
            "SELECT root FROM knowledge_vaults WHERE id=?1",
            [vault],
            |r| r.get(0),
        )
        .unwrap_or_default();
    let folder_bucket = |path: &str| -> String {
        let relative = crate::path_util::relative_to(
            std::path::Path::new(&root),
            std::path::Path::new(path),
        )
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| path.replace('\\', "/"));
        match relative.rsplit_once('/') {
            Some((folder, _)) => folder.to_string(),
            None => String::new(),
        }
    };

    let mut selected: Vec<(String, String, String)> = Vec::with_capacity(CAPPED_GRAPH_MAX_NODES);
    let mut seen_ids: HashSet<String> = HashSet::new();
    {
        let mut stmt = c
            .prepare(
                "SELECT n.id, n.title, n.path
                 FROM knowledge_edges e
                 CROSS JOIN knowledge_notes n ON n.id = e.source
                 WHERE n.vault_id = ?1 AND n.deleted = 0
                 GROUP BY n.id
                 ORDER BY COUNT(*) DESC, n.mtime_ns DESC, n.id
                 LIMIT ?2",
            )
            .map_err(|e| e.to_string())?;
        for row in stmt
            .query_map(params![vault, TOP_CONNECTED_MAX as i64], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?
        {
            let (id, title, path) = row.map_err(|e| e.to_string())?;
            if seen_ids.insert(id.clone()) {
                selected.push((id, title, path));
            }
        }
    }
    if selected.len() < CAPPED_GRAPH_MAX_NODES {
        let mut pool: HashMap<String, (String, String, String, i64)> = HashMap::new();
        let add_row = |pool: &mut HashMap<String, (String, String, String, i64)>,
                       seen_ids: &HashSet<String>,
                       row: (String, String, String, i64)| {
            if !seen_ids.contains(&row.0) {
                pool.entry(row.0.clone()).or_insert(row);
            }
        };
        // Random sample by UUID/pk order (uncorrelated with folders) ...
        {
            let mut stmt = c
                .prepare(
                    "SELECT id, title, path, mtime_ns FROM knowledge_notes
                     WHERE vault_id=?1 AND deleted=0
                     ORDER BY id LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            for row in stmt
                .query_map(params![vault, RANDOM_SAMPLE_POOL as i64], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .map_err(|e| e.to_string())?
            {
                if let Ok(entry) = row {
                    add_row(&mut pool, &seen_ids, entry);
                }
            }
        }
        // ... plus the newest notes so recent work is represented too.
        {
            let mut stmt = c
                .prepare(
                    "SELECT id, title, path, mtime_ns FROM knowledge_notes
                     WHERE vault_id=?1 AND deleted=0
                     ORDER BY mtime_ns DESC, id
                     LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            for row in stmt
                .query_map(params![vault, RECENT_SAMPLE_POOL as i64], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .map_err(|e| e.to_string())?
            {
                if let Ok(entry) = row {
                    add_row(&mut pool, &seen_ids, entry);
                }
            }
        }
        let mut buckets: std::collections::BTreeMap<String, Vec<(String, String, String, i64)>> =
            std::collections::BTreeMap::new();
        for entry in pool.into_values() {
            buckets
                .entry(folder_bucket(&entry.2))
                .or_default()
                .push(entry);
        }
        let mut bucket_lists: Vec<Vec<(String, String, String, i64)>> = buckets
            .into_values()
            .map(|mut list| {
                list.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.0.cmp(&b.0)));
                list
            })
            .collect();
        let mut cursors = vec![0usize; bucket_lists.len()];
        loop {
            let mut progressed = false;
            for (index, list) in bucket_lists.iter().enumerate() {
                if selected.len() >= CAPPED_GRAPH_MAX_NODES {
                    break;
                }
                if let Some((id, title, path, _)) = list.get(cursors[index]) {
                    cursors[index] += 1;
                    progressed = true;
                    if seen_ids.insert(id.clone()) {
                        selected.push((id.clone(), title.clone(), path.clone()));
                    }
                }
            }
            if !progressed || selected.len() >= CAPPED_GRAPH_MAX_NODES {
                break;
            }
        }
    }

    let id_to_path: HashMap<&str, &str> = selected
        .iter()
        .map(|(id, _, path)| (id.as_str(), path.as_str()))
        .collect();
    let id_to_title: HashMap<&str, &str> = selected
        .iter()
        .map(|(id, title, _)| (id.as_str(), title.as_str()))
        .collect();
    let path_to_title: HashMap<&str, &str> = selected
        .iter()
        .map(|(_, title, path)| (path.as_str(), title.as_str()))
        .collect();
    let mut ref_to_target: HashMap<String, String> = HashMap::new();
    for (_, title, path) in &selected {
        ref_to_target
            .entry(title.to_lowercase())
            .or_insert_with(|| title.clone());
        ref_to_target
            .entry(path.to_lowercase())
            .or_insert_with(|| title.clone());
    }
    // Alias resolution for the selected set only (bounded lookup).
    if !selected.is_empty() && super::table_exists(c, "aliases") {
        let placeholders = vec!["?"; selected.len()].join(",");
        let sql = format!(
            "SELECT note_id, alias FROM aliases
             WHERE note_id IN ({placeholders}) AND alias IS NOT NULL"
        );
        let values: Vec<rusqlite::types::Value> = selected
            .iter()
            .map(|(_, _, path)| rusqlite::types::Value::Text(path.clone()))
            .collect();
        let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
        for row in stmt
            .query_map(rusqlite::params_from_iter(values.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?
        {
            let (note_path, alias) = row.map_err(|e| e.to_string())?;
            if let Some(title) = path_to_title.get(note_path.as_str()) {
                ref_to_target
                    .entry(alias.to_lowercase())
                    .or_insert_with(|| (*title).to_string());
            }
        }
    }

    let nodes = selected
        .iter()
        .map(|(_, title, path)| crate::db::GraphNodeMeta {
            id: path.clone(),
            title: title.clone(),
            exists: true,
        })
        .collect();

    let mut links = Vec::new();
    if !selected.is_empty() {
        let placeholders = vec!["?"; selected.len()].join(",");
        let sql = format!(
            "SELECT e.source, e.target_ref FROM knowledge_edges e
             WHERE e.source IN ({placeholders})
             ORDER BY e.source, e.target_ref
             LIMIT ?"
        );
        let mut values: Vec<rusqlite::types::Value> = selected
            .iter()
            .map(|(id, _, _)| rusqlite::types::Value::Text(id.clone()))
            .collect();
        values.push(rusqlite::types::Value::Integer(
            (CAPPED_GRAPH_MAX_LINKS + 1) as i64,
        ));
        let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
        let mut seen = HashSet::new();
        for row in stmt
            .query_map(rusqlite::params_from_iter(values.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?
        {
            if links.len() >= CAPPED_GRAPH_MAX_LINKS {
                break;
            }
            let (source_id, target_ref) = row.map_err(|e| e.to_string())?;
            let Some(source_path) = id_to_path.get(source_id.as_str()) else {
                continue;
            };
            let target_key = target_ref.trim().to_lowercase();
            // Only targets that resolve to another selected note are kept; the
            // frontend never has to synthesize dangling nodes for the overview.
            let Some(target_title) = ref_to_target.get(&target_key) else {
                continue;
            };
            // Skip self-references.
            if id_to_title
                .get(source_id.as_str())
                .is_some_and(|source_title| source_title.eq_ignore_ascii_case(target_title))
            {
                continue;
            }
            if seen.insert((source_id.clone(), target_title.clone())) {
                links.push(crate::db::GraphLinkMeta {
                    source: source_path.to_string(),
                    target: target_title.clone(),
                });
            }
        }
    }

    let total_links: i64 = c
        .query_row(
            "SELECT count(*) FROM knowledge_edges e
             JOIN knowledge_notes n ON n.id = e.source
             WHERE n.vault_id = ?1 AND n.deleted = 0",
            [vault],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Ok(crate::db::GraphPayload {
        nodes,
        links,
        truncated: true,
        total_nodes,
        total_links: total_links.max(0) as usize,
    })
}
fn citation_target(target: &str) -> bool {
    let lower = target.trim().to_ascii_lowercase();
    let body = lower
        .strip_prefix("note")
        .or_else(|| lower.strip_prefix("nb"))
        .unwrap_or(&lower)
        .trim();
    !body.is_empty() && body.chars().all(|c| c.is_ascii_digit())
}
pub fn backlinks(
    c: &Connection,
    vault: &str,
    path: &str,
) -> Result<Vec<crate::db::BacklinkInfo>, String> {
    let target: Option<(String, String)> = c
        .query_row(
            "SELECT path, title FROM knowledge_notes
             WHERE vault_id=?1 AND path=?2 AND deleted=0",
            params![vault, path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((target_path, target_title)) = target else {
        return Ok(Vec::new());
    };
    // Resolve the small set of target spellings first, then use the
    // NOCASE-indexed target_ref edge index instead of scanning the whole vault.
    let mut targets: Vec<String> = vec![target_path, target_title];
    if super::table_exists(c, "aliases") {
        if let Ok(mut stmt) = c.prepare(
            "SELECT alias FROM aliases WHERE note_id=?1 AND alias IS NOT NULL LIMIT 128",
        ) {
            if let Ok(rows) = stmt.query_map([path], |r| r.get::<_, String>(0)) {
                for alias in rows.flatten() {
                    let alias = alias.trim().to_string();
                    if !alias.is_empty() {
                        targets.push(alias);
                    }
                }
            }
        }
    }
    targets.sort();
    targets.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    let placeholders = vec!["?"; targets.len()].join(",");
    let sql = format!(
        "SELECT DISTINCT n.path, n.title, e.start_line
         FROM knowledge_edges e
         CROSS JOIN knowledge_notes n ON n.id = e.source
         WHERE e.target_ref COLLATE NOCASE IN ({placeholders})
           AND n.vault_id = ? AND n.deleted = 0
         ORDER BY n.path, e.start_line"
    );
    let mut values: Vec<rusqlite::types::Value> = targets
        .into_iter()
        .map(rusqlite::types::Value::Text)
        .collect();
    values.push(rusqlite::types::Value::Text(vault.to_string()));
    let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
    let out = stmt
        .query_map(rusqlite::params_from_iter(values.iter()), |r| {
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

        // A real note with a citation-shaped title resolves, so its edge stays.
        super::super::sync(&c, &a, "/a/Note 1.md", "Target").unwrap();
        let projected = graph(&c, &a).unwrap();
        assert!(projected.links.iter().any(|link| link.target == "Note 1"));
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
