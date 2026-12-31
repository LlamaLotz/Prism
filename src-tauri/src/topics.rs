//! Paged topic summaries and topic note lists for large vaults.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GetTopicSummariesRequest {
    pub filter: Option<String>,
    pub sort: Option<String>,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TopicSummary {
    pub tag: String,
    pub note_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TopicSummariesPage {
    pub total_topics: usize,
    pub total_tagged_notes: usize,
    pub items: Vec<TopicSummary>,
    pub next_offset: Option<usize>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GetTopicNotesRequest {
    pub tag: String,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TopicNoteItem {
    pub path: String,
    pub relative_path: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TopicNotesPage {
    pub tag: String,
    pub total_notes: usize,
    pub items: Vec<TopicNoteItem>,
    pub next_cursor: Option<String>,
}

#[derive(Clone)]
struct CachedTopicEntry {
    key: String,
    tag: String,
    note_count: usize,
}

#[derive(Clone)]
struct CachedTopicSet {
    cache_key: String,
    entries: Arc<Vec<CachedTopicEntry>>,
    total_tagged: usize,
    filtered_total: HashMap<String, usize>,
}

static TOPIC_CACHE: OnceLock<Mutex<HashMap<String, Arc<CachedTopicSet>>>> = OnceLock::new();

fn topic_cache() -> &'static Mutex<HashMap<String, Arc<CachedTopicSet>>> {
    TOPIC_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drops all cached topic counts when a vault is activated; changes made while
/// running are tracked by `db::bump_tag_generation`.
pub(crate) fn invalidate_topic_cache() {
    if let Some(cache) = TOPIC_CACHE.get() {
        cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }
}

/// In-memory databases reuse the same path; drop their cached entries whenever
/// a fresh in-memory database is opened.
pub(crate) fn clear_memory_topic_cache() {
    if let Some(cache) = TOPIC_CACHE.get() {
        let mut map = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.retain(|scope, _| !scope.starts_with("mem:"));
    }
}

fn vault_path_range(root: &Path) -> (String, String) {
    let root_key = crate::vault_tree::vault_root_key(root);
    let prefix = crate::vault_tree::vault_path_prefix(&root_key);
    let upper = crate::vault_tree::prefix_upper_bound(&prefix);
    (prefix, upper)
}

/// Streams tags scoped to the active vault through the `tags` primary key
/// `(note_id, tag_name)` prefix range. Groups by `tag_key` rules without
/// holding note sets in memory: rows arrive grouped by note_id, so a small
/// per-note seen-key set is all that is needed.
const TOPIC_SCAN_SQL: &str =
    "SELECT t.note_id, t.tag_name
     FROM tags t
     LEFT JOIN notes n ON n.id = t.note_id
     LEFT JOIN knowledge_notes kn ON kn.path = t.note_id AND kn.vault_id = ?3
     WHERE t.note_id >= ?1 AND t.note_id < ?2
       AND (n.id IS NOT NULL OR (kn.id IS NOT NULL AND kn.deleted = 0))
       AND COALESCE(kn.deleted, 0) = 0
     ORDER BY t.note_id, t.tag_name";

struct TopicScan {
    counts: HashMap<String, (String, usize)>,
    total_tagged: usize,
}

fn scan_vault_tags(
    conn: &Connection,
    vault_id: &str,
    prefix: &str,
    upper: &str,
    filter: Option<&str>,
) -> Result<TopicScan, String> {
    let mut stmt = conn
        .prepare_cached(TOPIC_SCAN_SQL)
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(params![prefix, upper, vault_id])
        .map_err(|e| e.to_string())?;
    let mut counts: HashMap<String, (String, usize)> = HashMap::new();
    let mut total_tagged = 0usize;
    let mut current_note: Option<String> = None;
    let mut seen: HashSet<String> = HashSet::new();
    let mut note_has_valid = false;
    let mut note_matches_filter = false;
    let flush_note = |note_has_valid: bool, note_matches_filter: bool, total: &mut usize| {
        match filter {
            Some(_) if note_matches_filter => *total += 1,
            None if note_has_valid => *total += 1,
            _ => {}
        }
    };
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let note_id: String = row.get(0).map_err(|e| e.to_string())?;
        let raw: String = row.get(1).map_err(|e| e.to_string())?;
        if current_note.as_deref() != Some(note_id.as_str()) {
            if current_note.is_some() {
                flush_note(note_has_valid, note_matches_filter, &mut total_tagged);
            }
            current_note = Some(note_id);
            seen.clear();
            note_has_valid = false;
            note_matches_filter = false;
        }
        let Some(key) = crate::db::tag_key(&raw) else {
            continue;
        };
        if !seen.insert(key.clone()) {
            continue;
        }
        note_has_valid = true;
        let matches = match filter {
            Some(filter) => key.contains(filter),
            None => true,
        };
        if matches {
            note_matches_filter = true;
            let display = crate::db::normalize_tag(&raw).unwrap_or_else(|| raw.clone());
            counts
                .entry(key)
                .and_modify(|entry| entry.1 += 1)
                .or_insert((display, 1));
        }
    }
    if current_note.is_some() {
        flush_note(note_has_valid, note_matches_filter, &mut total_tagged);
    }
    Ok(TopicScan {
        counts,
        total_tagged,
    })
}

fn cache_identity(conn: &Connection, vault_id: &str) -> Result<(String, String), String> {
    let path = conn.path().unwrap_or("").to_string();
    let generation: i64 = conn
        .query_row(
            "SELECT CAST(cursor AS INTEGER) FROM maintenance_state
             WHERE vault_id='' AND task='tag_generation'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(0);
    let total_changes: i64 = conn
        .query_row("SELECT total_changes()", [], |r| r.get(0))
        .unwrap_or(0);
    let scope = if path.is_empty() || path == ":memory:" {
        format!("mem:{:p}|{vault_id}", conn as *const Connection)
    } else {
        format!("{path}|{vault_id}")
    };
    // `total_changes` only matters to a connection that writes and then reads.
    let key = format!("{scope}|{generation}|{total_changes}");
    Ok((scope, key))
}

fn load_topic_cache(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) -> Result<Arc<CachedTopicSet>, String> {
    let (scope, cache_key) = cache_identity(conn, vault_id)?;
    let remembered = topic_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&scope)
        .cloned();
    let path = conn.path().unwrap_or("");
    match remembered {
        Some(entry) if entry.cache_key == cache_key || counting_beside(&scope) => {
            return Ok(entry)
        }
        Some(_) => {}
        // Nothing yet in this run: what an earlier one counted answers at once.
        None if !path.is_empty() && path != ":memory:" => {
            if let Some(set) = stored_topics(conn, vault_id, &scope, &cache_key)? {
                if set.cache_key != cache_key {
                    count_beside(path.to_string(), vault_id.to_string(), root.to_path_buf(), scope);
                }
                return Ok(set);
            }
        }
        None => {}
    }
    count_topics(conn, vault_id, root, scope, cache_key)
}

/// Stored counts older than this are counted again even when no tag has been
/// seen to change, so that a wrong count does not last.
const STORED_TOPICS_SECS: i64 = 24 * 60 * 60;
const TOPICS_TASK: &str = "topic_summaries";
/// The cache key of counts that are returned once and are not current.
const OUTDATED: &str = "";

/// The generation the tags were at, the notes tagged, and each topic.
type StoredTopics = (i64, usize, Vec<(String, String, usize)>);

fn tag_generation(cache_key: &str) -> i64 {
    cache_key
        .rsplit('|')
        .nth(1)
        .and_then(|part| part.parse().ok())
        .unwrap_or(0)
}

/// The counts an earlier run stored, remembered as current only if the tags are
/// as they were then.
fn stored_topics(
    conn: &Connection,
    vault_id: &str,
    scope: &str,
    cache_key: &str,
) -> Result<Option<Arc<CachedTopicSet>>, String> {
    let row: Option<(String, i64)> = conn
        .query_row(
            "SELECT cursor, unixepoch()-updated_at FROM maintenance_state
             WHERE vault_id=?1 AND task=?2",
            params![vault_id, TOPICS_TASK],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((text, age)) = row else {
        return Ok(None);
    };
    let Ok((generation, total_tagged, topics)) = serde_json::from_str::<StoredTopics>(&text)
    else {
        return Ok(None);
    };
    let current = generation == tag_generation(cache_key) && age < STORED_TOPICS_SECS;
    let entries = topics
        .into_iter()
        .map(|(key, tag, note_count)| CachedTopicEntry {
            key,
            tag,
            note_count,
        })
        .collect();
    Ok(Some(remember(
        scope.to_string(),
        if current { cache_key } else { OUTDATED }.to_string(),
        entries,
        total_tagged,
    )))
}

fn remember(
    scope: String,
    cache_key: String,
    entries: Vec<CachedTopicEntry>,
    total_tagged: usize,
) -> Arc<CachedTopicSet> {
    let set = Arc::new(CachedTopicSet {
        cache_key,
        entries: Arc::new(entries),
        total_tagged,
        filtered_total: HashMap::new(),
    });
    topic_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(scope, set.clone());
    set
}

fn counting() -> &'static Mutex<HashSet<String>> {
    static COUNTING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    COUNTING.get_or_init(Default::default)
}

fn counting_beside(scope: &str) -> bool {
    counting()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(scope)
}

/// Counts the topics on a connection of its own, one count per vault at a time.
fn count_beside(path: String, vault_id: String, root: std::path::PathBuf, scope: String) {
    if !counting()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(scope.clone())
    {
        return;
    }
    std::thread::spawn(move || {
        let counted = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|e| e.to_string())
            .and_then(|conn| {
                let (_, cache_key) = cache_identity(&conn, &vault_id)?;
                count_topics(&conn, &vault_id, &root, scope.clone(), cache_key).map(|_| ())
            });
        if let Err(error) = counted {
            log::warn!("topic counts: {error}");
        }
        counting()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&scope);
    });
}

fn count_topics(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    scope: String,
    cache_key: String,
) -> Result<Arc<CachedTopicSet>, String> {
    let (prefix, upper) = vault_path_range(root);
    let scan = scan_vault_tags(conn, vault_id, &prefix, &upper, None)?;
    let mut entries: Vec<CachedTopicEntry> = scan
        .counts
        .into_iter()
        .map(|(key, (tag, note_count))| CachedTopicEntry {
            key,
            tag,
            note_count,
        })
        .collect();
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    store_topics(conn, vault_id, tag_generation(&cache_key), scan.total_tagged, &entries);
    Ok(remember(scope, cache_key, entries, scan.total_tagged))
}

/// Keeps counted topics for the next run. Another writer holding the database
/// only means they are counted again then.
fn store_topics(
    conn: &Connection,
    vault_id: &str,
    generation: i64,
    total_tagged: usize,
    entries: &[CachedTopicEntry],
) {
    if conn.path().is_none_or(|path| path.is_empty() || path == ":memory:") {
        return;
    }
    let topics = entries
        .iter()
        .map(|e| (e.key.clone(), e.tag.clone(), e.note_count))
        .collect();
    let stored: StoredTopics = (generation, total_tagged, topics);
    let written = serde_json::to_string(&stored)
        .map_err(|e| e.to_string())
        .and_then(|text| {
            conn.execute(
                "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
                 VALUES(?1,?2,'done',?3,unixepoch())
                 ON CONFLICT(vault_id,task) DO UPDATE SET
                    cursor=excluded.cursor, updated_at=excluded.updated_at",
                params![vault_id, TOPICS_TASK, text],
            )
            .map_err(|e| e.to_string())
        });
    if let Err(error) = written {
        log::debug!("topic counts not stored: {error}");
    }
}

fn filtered_tagged_total(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    filter_key: &str,
    cache: &CachedTopicSet,
) -> Result<usize, String> {
    if filter_key.is_empty() {
        return Ok(cache.total_tagged);
    }
    let (scope, cache_key) = cache_identity(conn, vault_id)?;
    {
        let guard = topic_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = guard.get(&scope) {
            if entry.cache_key == cache_key {
                if let Some(total) = entry.filtered_total.get(filter_key) {
                    return Ok(*total);
                }
            }
        }
    }
    let (prefix, upper) = vault_path_range(root);
    let scan = scan_vault_tags(conn, vault_id, &prefix, &upper, Some(filter_key))?;
    let total = scan.total_tagged;
    let mut guard = topic_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entry) = guard.get_mut(&scope) {
        if entry.cache_key == cache_key {
            Arc::make_mut(entry)
                .filtered_total
                .insert(filter_key.to_string(), total);
        }
    }
    Ok(total)
}

pub(crate) fn get_topic_summaries_for(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    filter: Option<String>,
    sort: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<TopicSummariesPage, String> {
    let sort = sort.unwrap_or_else(|| "alpha".to_string());
    let sort = match sort.as_str() {
        "alpha" => "alpha",
        "notes" => "notes",
        other => {
            return Err(format!(
                "INVALID_INPUT: unsupported sort '{other}' (expected 'alpha' or 'notes')"
            ))
        }
    };
    let offset = offset.unwrap_or(0);
    let limit = limit.unwrap_or(200).clamp(1, 1000);
    let filter_key: Option<String> = filter
        .as_deref()
        .and_then(crate::db::normalize_tag)
        .map(|text| text.to_lowercase());
    let cache = load_topic_cache(conn, vault_id, root)?;
    let total_tagged_notes = match &filter_key {
        Some(filter_key) => filtered_tagged_total(conn, vault_id, root, filter_key, &cache)?,
        None => cache.total_tagged,
    };
    let mut items: Vec<&CachedTopicEntry> = cache
        .entries
        .iter()
        .filter(|entry| {
            filter_key
                .as_deref()
                .map_or(true, |filter| entry.key.contains(filter))
        })
        .collect();
    if sort == "notes" {
        items.sort_by(|a, b| {
            b.note_count
                .cmp(&a.note_count)
                .then_with(|| a.key.cmp(&b.key))
        });
    } else {
        items.sort_by(|a, b| a.key.cmp(&b.key));
    }
    let total_topics = items.len();
    let page: Vec<TopicSummary> = items
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|entry| TopicSummary {
            tag: entry.tag.clone(),
            note_count: entry.note_count,
        })
        .collect();
    let next_offset = if offset + page.len() < total_topics {
        Some(offset + page.len())
    } else {
        None
    };
    Ok(TopicSummariesPage {
        total_topics,
        total_tagged_notes,
        items: page,
        next_offset,
    })
}

#[derive(Debug, Serialize, Deserialize)]
struct TopicCursor {
    title: String,
    path: String,
}

fn encode_topic_cursor(title: &str, path: &str) -> Result<String, String> {
    use base64::Engine;
    let bytes = serde_json::to_vec(&TopicCursor {
        title: title.to_string(),
        path: path.to_string(),
    })
    .map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn decode_topic_cursor(cursor: &str) -> Result<TopicCursor, String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| "INVALID_INPUT: invalid topic cursor".to_string())?;
    serde_json::from_slice(&bytes).map_err(|_| "INVALID_INPUT: invalid topic cursor".to_string())
}

fn topic_notes_sql(variant_count: usize) -> String {
    let variant_count = variant_count.max(1);
    let mut clauses = Vec::with_capacity(variant_count);
    let mut next = 1usize;
    for _ in 0..variant_count {
        clauses.push(format!(
            "SELECT t.note_id FROM tags t WHERE t.tag_name = ?{next} COLLATE NOCASE \
             AND t.note_id >= ?{} AND t.note_id < ?{}",
            next + 1,
            next + 2
        ));
        next += 3;
    }
    let vault_param = next;
    let cursor_title_param = next + 1;
    let cursor_path_param = next + 2;
    let limit_param = next + 3;
    format!(
        "WITH matched(note_id) AS (
           {clauses}
         )
         SELECT m.note_id AS id,
                COALESCE(n.path, kn.path, m.note_id) AS path,
                COALESCE(n.title, kn.title, '') AS title
         FROM matched m
         LEFT JOIN notes n ON n.id = m.note_id
         LEFT JOIN knowledge_notes kn ON kn.path = m.note_id AND kn.vault_id = ?{vault_param}
         WHERE (n.id IS NOT NULL OR (kn.id IS NOT NULL AND kn.deleted = 0))
           AND COALESCE(kn.deleted, 0) = 0
           AND (
             ?{cursor_title_param} IS NULL
             OR COALESCE(n.title, kn.title, '') COLLATE NOCASE > ?{cursor_title_param} COLLATE NOCASE
             OR (
               COALESCE(n.title, kn.title, '') COLLATE NOCASE = ?{cursor_title_param} COLLATE NOCASE
               AND COALESCE(n.path, kn.path, m.note_id) > ?{cursor_path_param}
             )
           )
         ORDER BY COALESCE(n.title, kn.title, '') COLLATE NOCASE,
                  COALESCE(n.path, kn.path, m.note_id)
         LIMIT ?{limit_param}",
        clauses = clauses.join(" UNION ")
    )
}

#[derive(Clone)]
struct SingleTopic {
    count: usize,
    tag: Option<String>,
    variants: Vec<String>,
}

type SingleTopics = HashMap<String, (String, HashMap<String, SingleTopic>)>;
static SINGLE_TOPICS: OnceLock<Mutex<SingleTopics>> = OnceLock::new();

fn topic_count_sql(variant_count: usize) -> String {
    let clauses: Vec<String> = (0..variant_count.max(1))
        .map(|index| {
            let first = index * 3 + 1;
            format!(
                "SELECT t.note_id FROM tags t WHERE t.tag_name = ?{first} COLLATE NOCASE \
                 AND t.note_id >= ?{} AND t.note_id < ?{}",
                first + 1,
                first + 2
            )
        })
        .collect();
    let vault_param = variant_count.max(1) * 3 + 1;
    format!(
        "WITH matched(note_id) AS ({})
         SELECT count(*), min(m.note_id) FROM matched m
         LEFT JOIN notes n ON n.id = m.note_id
         LEFT JOIN knowledge_notes kn ON kn.path = m.note_id AND kn.vault_id = ?{vault_param}
         WHERE (n.id IS NOT NULL OR (kn.id IS NOT NULL AND kn.deleted = 0))
           AND COALESCE(kn.deleted, 0) = 0",
        clauses.join(" UNION ")
    )
}

/// Count, display spelling and stored spellings of one topic, from the tag
/// index alone. Cached until the tag generation moves.
fn single_topic(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    key: &str,
) -> Result<SingleTopic, String> {
    let (scope, cache_key) = cache_identity(conn, vault_id)?;
    let cache = SINGLE_TOPICS.get_or_init(Default::default);
    if let Some((stamp, topics)) = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&scope)
    {
        if *stamp == cache_key {
            if let Some(topic) = topics.get(key) {
                return Ok(topic.clone());
            }
        }
    }
    let variants = crate::db::tag_variants(conn, key)?;
    let (prefix, upper) = vault_path_range(root);
    let mut values: Vec<rusqlite::types::Value> = Vec::new();
    for variant in &variants {
        values.push(variant.clone().into());
        values.push(prefix.clone().into());
        values.push(upper.clone().into());
    }
    values.push(vault_id.to_string().into());
    let (count, first): (i64, Option<String>) = conn
        .query_row(
            &topic_count_sql(variants.len()),
            rusqlite::params_from_iter(values.iter()),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    let mut tag = None;
    if let Some(note_id) = first {
        let mut stmt = conn
            .prepare_cached("SELECT tag_name FROM tags WHERE note_id=?1 ORDER BY tag_name")
            .map_err(|e| e.to_string())?;
        for name in stmt
            .query_map([&note_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
        {
            let name = name.map_err(|e| e.to_string())?;
            if crate::db::tag_key(&name).as_deref() == Some(key) {
                tag = crate::db::normalize_tag(&name);
                break;
            }
        }
    }
    let topic = SingleTopic {
        count: count as usize,
        tag,
        variants,
    };
    let mut guard = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = guard.entry(scope).or_default();
    if entry.0 != cache_key {
        *entry = (cache_key, HashMap::new());
    }
    entry.1.insert(key.to_string(), topic.clone());
    Ok(topic)
}

pub(crate) fn get_topic_notes_for(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    tag: String,
    cursor: Option<String>,
    limit: Option<usize>,
) -> Result<TopicNotesPage, String> {
    let normalized_tag = crate::db::normalize_tag(&tag)
        .ok_or_else(|| "INVALID_INPUT: tag must not be empty".to_string())?;
    let key = crate::db::tag_key(&tag)
        .ok_or_else(|| "INVALID_INPUT: tag must not be empty".to_string())?;
    let limit = limit.unwrap_or(200).clamp(1, 1000);
    let cursor = match cursor.as_deref().filter(|value| !value.is_empty()) {
        Some(cursor) => Some(decode_topic_cursor(cursor)?),
        None => None,
    };
    let topic = single_topic(conn, vault_id, root, &key)?;
    let total_notes = topic.count;
    let response_tag = topic.tag.unwrap_or(normalized_tag);
    if total_notes == 0 {
        return Ok(TopicNotesPage {
            tag: response_tag,
            total_notes: 0,
            items: Vec::new(),
            next_cursor: None,
        });
    }
    let (prefix, upper) = vault_path_range(root);
    let variants = topic.variants;
    let sql = topic_notes_sql(variants.len());
    let mut values: Vec<rusqlite::types::Value> = Vec::new();
    for variant in &variants {
        values.push(variant.clone().into());
        values.push(prefix.clone().into());
        values.push(upper.clone().into());
    }
    values.push(vault_id.to_string().into());
    values.push(cursor.as_ref().map(|cursor| cursor.title.clone()).into());
    values.push(cursor.as_ref().map(|cursor| cursor.path.clone()).into());
    values.push(((limit + 1) as i64).into());
    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let has_more = rows.len() > limit;
    let page_rows: Vec<(String, String, String)> = rows.into_iter().take(limit).collect();
    let next_cursor = if has_more {
        page_rows
            .last()
            .map(|(_, path, title)| encode_topic_cursor(title, path))
            .transpose()?
    } else {
        None
    };
    let items = page_rows
        .into_iter()
        .map(|(_, path, title)| {
            let abs = crate::path_util::path_id(Path::new(&path));
            let relative_path = crate::vault_tree::relative_slashes(root, Path::new(&abs))
                .unwrap_or_else(|| abs.clone());
            TopicNoteItem {
                path: abs,
                relative_path,
                title,
            }
        })
        .collect();
    Ok(TopicNotesPage {
        tag: response_tag,
        total_notes,
        items,
        next_cursor,
    })
}

fn map_topic_error(error: String) -> String {
    if error.starts_with("INVALID_INPUT:")
        || error.starts_with("STORAGE_ERROR:")
        || error.starts_with("VAULT_CHANGED:")
    {
        error
    } else {
        format!("STORAGE_ERROR: {error}")
    }
}

#[tauri::command]
pub async fn get_topic_summaries(
    app: tauri::AppHandle,
    filter: Option<String>,
    sort: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<TopicSummariesPage, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = crate::knowledge::current(&app).map_err(|_| {
            "VAULT_CHANGED: Open a vault before loading topics.".to_string()
        })?;
        let conn = crate::db::init_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        get_topic_summaries_for(
            &conn,
            &scope.vault_id,
            &scope.root,
            filter,
            sort,
            offset,
            limit,
        )
        .map_err(map_topic_error)
    })
    .await
    .map_err(|e| format!("STORAGE_ERROR: {e}"))?
}

#[tauri::command]
pub async fn get_topic_notes(
    app: tauri::AppHandle,
    tag: String,
    cursor: Option<String>,
    limit: Option<usize>,
) -> Result<TopicNotesPage, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = crate::knowledge::current(&app).map_err(|_| {
            "VAULT_CHANGED: Open a vault before loading topics.".to_string()
        })?;
        let conn = crate::db::init_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        get_topic_notes_for(&conn, &scope.vault_id, &scope.root, tag, cursor, limit)
            .map_err(map_topic_error)
    })
    .await
    .map_err(|e| format!("STORAGE_ERROR: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;

    fn add_note(conn: &Connection, path: &str, title: &str, tags: &[&str]) {
        conn.execute(
            "INSERT INTO notes(id,title,path,updated_at,parent_rel) VALUES(?1,?2,?1,0,'')",
            params![path, title],
        )
        .unwrap();
        for tag in tags {
            conn.execute(
                "INSERT INTO tags(note_id,tag_name) VALUES(?1,?2)",
                params![path, tag],
            )
            .unwrap();
        }
    }

    fn fixture() -> (Database, String, String) {
        let db = Database::open(":memory:").unwrap();
        let va = crate::knowledge::vault(&db.conn, Path::new("/vault-a")).unwrap();
        let vb = crate::knowledge::vault(&db.conn, Path::new("/vault-b")).unwrap();
        add_note(
            &db.conn,
            "/vault-a/z/Alpha.md",
            "Alpha",
            &["@Physics", "biology"],
        );
        add_note(
            &db.conn,
            "/vault-a/a/Alpha.md",
            "Alpha",
            &["#PHYSICS", "biology"],
        );
        add_note(
            &db.conn,
            "/vault-a/m/Beta.md",
            "Beta",
            &["biology", "math"],
        );
        add_note(
            &db.conn,
            "/vault-b/x.md",
            "Alpha",
            &["physics", "biology", "only-b"],
        );
        (db, va, vb)
    }

    /// Two notes with one tag in a database file, summarized once.
    fn stored_vault() -> (tempfile::TempDir, Connection, String, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        std::fs::create_dir(&root).unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        let file = dir.path().join("topics.sqlite");
        let conn = Database::open(&file).unwrap().conn;
        let vault = crate::knowledge::vault(&conn, &root).unwrap();
        let prefix = vault_path_range(&root).0;
        for name in ["a.md", "b.md"] {
            add_note(&conn, &format!("{prefix}{name}"), name, &["kept"]);
        }
        assert_eq!(tagged(&conn, &vault, &root), 2);
        (dir, conn, vault, root)
    }

    fn tagged(conn: &Connection, vault: &str, root: &Path) -> usize {
        get_topic_summaries_for(conn, vault, root, None, None, None, None)
            .unwrap()
            .total_tagged_notes
    }

    /// As after a restart: nothing of this database is remembered.
    fn forget(conn: &Connection, vault: &str) {
        let scope = cache_identity(conn, vault).unwrap().0;
        topic_cache().lock().unwrap().remove(&scope);
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let started = std::time::Instant::now();
        while !done() {
            assert!(started.elapsed().as_secs() < 30, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn the_first_summary_after_a_start_reads_the_stored_counts() {
        let (_dir, conn, vault, root) = stored_vault();
        // Nothing left to count, and nothing that says the tags changed.
        conn.execute("DELETE FROM tags", []).unwrap();
        forget(&conn, &vault);
        assert_eq!(tagged(&conn, &vault, &root), 2);
    }

    #[test]
    fn stored_counts_of_changed_tags_are_returned_and_counted_again() {
        let (_dir, conn, vault, root) = stored_vault();
        conn.execute("DELETE FROM tags", []).unwrap();
        crate::db::bump_tag_generation(&conn).unwrap();
        forget(&conn, &vault);
        assert_eq!(tagged(&conn, &vault, &root), 2);
        wait_until("never counted again", || tagged(&conn, &vault, &root) == 0);
        // A change while running is counted before it is answered.
        add_note(&conn, &format!("{}c.md", vault_path_range(&root).0), "c", &["new"]);
        crate::db::bump_tag_generation(&conn).unwrap();
        wait_until("the change was not counted", || tagged(&conn, &vault, &root) == 1);
    }

    #[test]
    fn old_stored_counts_do_not_outlast_a_count_that_failed() {
        let (_dir, conn, vault, root) = stored_vault();
        crate::db::bump_tag_generation(&conn).unwrap();
        conn.execute_batch("ALTER TABLE tags RENAME TO tags_away").unwrap();
        forget(&conn, &vault);
        assert_eq!(tagged(&conn, &vault, &root), 2);
        let scope = cache_identity(&conn, &vault).unwrap().0;
        wait_until("the count never ended", || !counting_beside(&scope));
        conn.execute_batch("ALTER TABLE tags_away RENAME TO tags; DELETE FROM tags")
            .unwrap();
        // Waited for: another test opening a database clears every cache.
        wait_until("never counted again", || tagged(&conn, &vault, &root) == 0);
    }

    #[test]
    fn summaries_group_by_tag_key_filter_sort_and_page() {
        let (db, va, _vb) = fixture();
        let root = Path::new("/vault-a");
        let page = get_topic_summaries_for(&db.conn, &va, root, None, None, None, Some(10))
            .unwrap();
        assert_eq!(page.total_topics, 3);
        assert_eq!(page.total_tagged_notes, 3);
        let counts: HashMap<String, usize> = page
            .items
            .iter()
            .map(|item| (item.tag.to_lowercase(), item.note_count))
            .collect();
        assert_eq!(counts.get("biology"), Some(&3));
        assert_eq!(counts.get("physics"), Some(&2));
        assert_eq!(counts.get("math"), Some(&1));
        assert!(page.next_offset.is_none());

        let filtered = get_topic_summaries_for(
            &db.conn,
            &va,
            root,
            Some("BIO".into()),
            Some("alpha".into()),
            None,
            None,
        )
        .unwrap();
        assert_eq!(filtered.total_topics, 1);
        assert_eq!(filtered.total_tagged_notes, 3);
        assert_eq!(filtered.items[0].tag.to_lowercase(), "biology");
        assert_eq!(filtered.items[0].note_count, 3);

        let by_notes = get_topic_summaries_for(
            &db.conn,
            &va,
            root,
            None,
            Some("notes".into()),
            None,
            None,
        )
        .unwrap();
        let ordered: Vec<(String, usize)> = by_notes
            .items
            .iter()
            .map(|item| (item.tag.to_lowercase(), item.note_count))
            .collect();
        assert_eq!(
            ordered,
            vec![
                ("biology".to_string(), 3),
                ("physics".to_string(), 2),
                ("math".to_string(), 1),
            ]
        );

        let page1 =
            get_topic_summaries_for(&db.conn, &va, root, None, None, Some(0), Some(2)).unwrap();
        assert_eq!(page1.items.len(), 2);
        assert_eq!(page1.next_offset, Some(2));
        let page2 =
            get_topic_summaries_for(&db.conn, &va, root, None, None, Some(2), Some(2)).unwrap();
        assert_eq!(page2.items.len(), 1);
        assert!(page2.next_offset.is_none());

        let error = get_topic_summaries_for(
            &db.conn,
            &va,
            root,
            None,
            Some("bogus".into()),
            None,
            None,
        )
        .unwrap_err();
        assert!(error.starts_with("INVALID_INPUT:"), "{error}");

        // Cache invalidates when tag/publication state changes.
        add_note(&db.conn, "/vault-a/c/Chem.md", "Chem", &["chemistry"]);
        let updated = get_topic_summaries_for(&db.conn, &va, root, None, None, None, None).unwrap();
        assert_eq!(updated.total_topics, 4);
    }

    #[test]
    fn topic_notes_page_by_title_and_path_without_gaps_or_repeats() {
        let (db, va, _vb) = fixture();
        let root = Path::new("/vault-a");
        let first = get_topic_notes_for(&db.conn, &va, root, "biology".into(), None, Some(2))
            .unwrap();
        assert_eq!(first.total_notes, 3);
        let first_paths: Vec<String> = first.items.iter().map(|item| item.path.clone()).collect();
        assert_eq!(
            first_paths,
            vec![
                "/vault-a/a/Alpha.md".to_string(),
                "/vault-a/z/Alpha.md".to_string()
            ]
        );
        assert_eq!(first.items[0].relative_path, "a/Alpha.md");
        assert_eq!(first.items[0].title, "Alpha");
        assert!(first.next_cursor.is_some());
        let second = get_topic_notes_for(
            &db.conn,
            &va,
            root,
            "@BIOLOGY".into(),
            first.next_cursor.clone(),
            Some(2),
        )
        .unwrap();
        assert_eq!(second.total_notes, 3);
        let second_paths: Vec<String> = second.items.iter().map(|item| item.path.clone()).collect();
        assert_eq!(second_paths, vec!["/vault-a/m/Beta.md".to_string()]);
        assert!(second.next_cursor.is_none());
        // Tag variants such as `@Physics`/`#PHYSICS` all resolve to the topic.
        let physics = get_topic_notes_for(&db.conn, &va, root, "@physics".into(), None, None)
            .unwrap();
        assert_eq!(physics.total_notes, 2);
        assert_eq!(physics.items.len(), 2);
        for item in &physics.items {
            assert!(!item.path.starts_with("/vault-b/"), "{item:?}");
        }
        let missing = get_topic_notes_for(&db.conn, &va, root, "nope".into(), None, None).unwrap();
        assert_eq!(missing.total_notes, 0);
        assert!(missing.items.is_empty());
        let bad_cursor = get_topic_notes_for(
            &db.conn,
            &va,
            root,
            "biology".into(),
            Some("not-a-cursor".into()),
            None,
        )
        .unwrap_err();
        assert!(bad_cursor.starts_with("INVALID_INPUT:"), "{bad_cursor}");
    }

    #[test]
    fn topic_queries_use_index_seeks() {
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let va = crate::knowledge::vault(c, Path::new("/vault-a")).unwrap();
        let explain = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> String {
            let mut stmt = c
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap_or_else(|e| panic!("prepare failed for {sql}: {e}"));
            let details = stmt
                .query_map(params, |r| r.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect::<Vec<_>>();
            details.join("\n")
        };
        let scan = explain(TOPIC_SCAN_SQL, &[&"/vault-a/", &"/vault-a0", &va]);
        assert!(scan.contains("SEARCH"), "topic scan must seek: {scan}");
        assert!(
            !scan.to_uppercase().contains("SCAN TAGS"),
            "topic scan must not scan tags: {scan}"
        );
        assert!(
            !scan.to_uppercase().contains("SCAN NOTES"),
            "topic scan must not scan notes: {scan}"
        );
        let notes_sql = topic_notes_sql(3);
        let values: Vec<rusqlite::types::Value> = vec![
            "physics".to_string().into(),
            "/vault-a/".to_string().into(),
            "/vault-a0".to_string().into(),
            "@physics".to_string().into(),
            "/vault-a/".to_string().into(),
            "/vault-a0".to_string().into(),
            "#physics".to_string().into(),
            "/vault-a/".to_string().into(),
            "/vault-a0".to_string().into(),
            va.into(),
            rusqlite::types::Value::Null,
            rusqlite::types::Value::Null,
            51i64.into(),
        ];
        let refs: Vec<&dyn rusqlite::ToSql> = values
            .iter()
            .map(|value| value as &dyn rusqlite::ToSql)
            .collect();
        let notes = explain(&notes_sql, &refs);
        assert!(notes.contains("SEARCH"), "topic notes must seek: {notes}");
        assert!(
            notes.contains("idx_tags_name_nocase"),
            "topic notes should use the tag index: {notes}"
        );
        assert!(
            !notes.to_uppercase().contains("SCAN NOTES"),
            "topic notes must not scan notes: {notes}"
        );
    }

    #[test]
    fn only_tag_or_note_set_changes_invalidate_topic_counts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("topics.db");
        let reader = Database::open(&path).unwrap();
        let writer = Database::open(&path).unwrap();
        let v = crate::knowledge::vault(&writer.conn, Path::new("/vault-a")).unwrap();
        let note = "/vault-a/n.md";
        add_note(&writer.conn, note, "n", &[]);
        let save = |content: &str| {
            crate::knowledge::sync(&writer.conn, &v, note, content).unwrap();
        };
        let identity = || cache_identity(&reader.conn, &v).unwrap().1;
        save("---\ntags: [physics]\n---\none");
        let first = identity();
        save("---\ntags: [physics]\n---\ntwo, body only");
        assert_eq!(identity(), first, "a body edit must not recount topics");
        save("---\ntags: [math]\n---\ntwo");
        let second = identity();
        assert_ne!(second, first, "a tag change must recount");
        crate::knowledge::remove(&writer.conn, note).unwrap();
        assert_ne!(identity(), second, "a removed note must recount");
    }

    #[test]
    fn cold_topic_notes_count_one_tag_without_a_full_scan() {
        let db = Database::open(":memory:").unwrap();
        let v = crate::knowledge::vault(&db.conn, Path::new("/vault-a")).unwrap();
        add_note(&db.conn, "/vault-a/a.md", "a", &["Économie"]);
        add_note(&db.conn, "/vault-a/b.md", "b", &["ÉCONOMIE", "other"]);
        add_note(&db.conn, "/vault-b/c.md", "c", &["Économie"]);
        let root = Path::new("/vault-a");
        let page = get_topic_notes_for(&db.conn, &v, root, "économie".into(), None, None).unwrap();
        assert_eq!(page.total_notes, 2);
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.tag, "Économie");
        let scope = cache_identity(&db.conn, &v).unwrap().0;
        assert!(
            !topic_cache().lock().unwrap().contains_key(&scope),
            "no full tag scan for a single tag"
        );
    }

    #[test]
    fn single_topic_count_seeks_the_tag_index() {
        let db = Database::open(":memory:").unwrap();
        let plan = |sql: &str, values: &[&dyn rusqlite::ToSql]| -> String {
            let mut stmt = db.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let rows = stmt.query_map(values, |r| r.get::<_, String>(3)).unwrap();
            rows.map(Result::unwrap).collect::<Vec<_>>().join("\n")
        };
        let count = plan(&topic_count_sql(1), &[&"physics", &"/v/", &"/v0", &"v"]);
        assert!(count.contains("idx_tags_name_nocase"), "{count}");
        assert!(!count.contains("SCAN t") && !count.contains("SCAN n"), "{count}");
    }
}
