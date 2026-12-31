//! Paged topic summaries and topic note lists for large vaults.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

mod store;

pub(crate) use store::{mark, mark_range, mark_selected};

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
    /// Changes are still being counted: ask again.
    #[serde(default)]
    pub counting: bool,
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
    /// The vault's number in the stored counts, when they are read from there.
    vault: Option<i64>,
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

fn remember(scope: String, set: CachedTopicSet) -> Arc<CachedTopicSet> {
    let set = Arc::new(set);
    topic_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(scope, set.clone());
    set
}

/// The topics of the stored counts, kept in memory until a count moves.
fn read_counts(
    conn: &Connection,
    scope: String,
    counts: store::Counts,
) -> Result<Arc<CachedTopicSet>, String> {
    let cache_key = format!("{scope}|counts|{}|{}", counts.vault, counts.version);
    if let Some(entry) = topic_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&scope)
    {
        if entry.cache_key == cache_key {
            return Ok(entry.clone());
        }
    }
    let error = |e: rusqlite::Error| e.to_string();
    // No vault number: nothing has been stored for it yet.
    if counts.vault < 0 {
        return Ok(remember(
            scope,
            CachedTopicSet {
                cache_key,
                entries: Arc::new(Vec::new()),
                total_tagged: 0,
                filtered_total: HashMap::new(),
                vault: Some(counts.vault),
            },
        ));
    }
    let entries: Vec<CachedTopicEntry> = conn
        .prepare_cached("SELECT key,tag,notes FROM topic_counts WHERE vault=?1 ORDER BY key")
        .map_err(error)?
        .query_map([counts.vault], |r| {
            Ok(CachedTopicEntry {
                key: r.get(0)?,
                tag: r.get(1)?,
                note_count: r.get::<_, i64>(2)? as usize,
            })
        })
        .map_err(error)?
        .collect::<Result<_, _>>()
        .map_err(error)?;
    let total_tagged: i64 = conn
        .query_row(
            "SELECT tagged FROM topic_vaults WHERE vault=?1",
            [counts.vault],
            |r| r.get(0),
        )
        .optional()
        .map_err(error)?
        .unwrap_or(0);
    Ok(remember(
        scope,
        CachedTopicSet {
            cache_key,
            entries: Arc::new(entries),
            total_tagged: total_tagged as usize,
            filtered_total: HashMap::new(),
            vault: Some(counts.vault),
        },
    ))
}

fn load_topic_cache(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) -> Result<(Arc<CachedTopicSet>, bool), String> {
    let (scope, cache_key) = cache_identity(conn, vault_id)?;
    if let Some(counts) = store::counts(conn, vault_id, root)? {
        return Ok((read_counts(conn, scope, counts)?, !counts.current));
    }
    // Nothing is counted yet: the tags are read, once, while that is done.
    {
        let cache = topic_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = cache.get(&scope) {
            if entry.cache_key == cache_key {
                return Ok((entry.clone(), false));
            }
        }
    }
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
    let set = remember(
        scope,
        CachedTopicSet {
            cache_key,
            entries: Arc::new(entries),
            total_tagged: scan.total_tagged,
            filtered_total: HashMap::new(),
            vault: None,
        },
    );
    Ok((set, false))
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
    let scope = cache_identity(conn, vault_id)?.0;
    let cache_key = cache.cache_key.clone();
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
    let total = match cache.vault {
        Some(vault) => stored_filtered_total(conn, vault, filter_key, cache)?,
        None => {
            let (prefix, upper) = vault_path_range(root);
            scan_vault_tags(conn, vault_id, &prefix, &upper, Some(filter_key))?.total_tagged
        }
    };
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

/// Notes with any of the topics a filter leaves. Only several topics, not all
/// of them, make the notes that share some have to be told apart.
fn stored_filtered_total(
    conn: &Connection,
    vault: i64,
    filter_key: &str,
    cache: &CachedTopicSet,
) -> Result<usize, String> {
    let matching: Vec<&CachedTopicEntry> = cache
        .entries
        .iter()
        .filter(|entry| entry.key.contains(filter_key))
        .collect();
    match matching.as_slice() {
        [] => Ok(0),
        [only] => Ok(only.note_count),
        all if all.len() == cache.entries.len() => Ok(cache.total_tagged),
        some => {
            let keys: Vec<&str> = some.iter().map(|entry| entry.key.as_str()).collect();
            let keys = serde_json::to_string(&keys).map_err(|e| e.to_string())?;
            conn.query_row(
                "SELECT count(DISTINCT note) FROM topic_members
                 WHERE topic IN (SELECT topic FROM topic_counts
                                 WHERE vault=?1 AND key IN (SELECT value FROM json_each(?2)))",
                params![vault, keys],
                |r| r.get::<_, i64>(0),
            )
            .map(|total| total as usize)
            .map_err(|e| e.to_string())
        }
    }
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
    let (cache, counting) = load_topic_cache(conn, vault_id, root)?;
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
        counting,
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
    // Stored members that have seen every change answer by their index.
    if let Some(counts) = store::counts_if_built(conn, vault_id, root)?.filter(|c| c.current) {
        return stored_topic_notes(conn, counts.vault, root, &key, normalized_tag, cursor, limit);
    }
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
    notes_page(root, response_tag, total_notes, rows, limit)
}

const MEMBER_PAGE_SQL: &str = "SELECT i.path,i.path,m.title
     FROM topic_members m CROSS JOIN topic_ids i ON i.note=m.note
     WHERE m.topic=?1
     ORDER BY m.title, i.path LIMIT ?2";
/// The rest of a title, then the titles after it: two seeks.
const MEMBER_PAGE_AFTER_SQL: &str = "SELECT i.path,i.path,m.title
     FROM topic_members m CROSS JOIN topic_ids i ON i.note=m.note
     WHERE m.topic=?1 AND m.title=?3 AND i.path>?4
     UNION ALL
     SELECT i.path,i.path,m.title
     FROM topic_members m CROSS JOIN topic_ids i ON i.note=m.note
     WHERE m.topic=?1 AND m.title>?3
     ORDER BY 3, 1 LIMIT ?2";

fn stored_topic_notes(
    conn: &Connection,
    vault: i64,
    root: &Path,
    key: &str,
    asked: String,
    cursor: Option<TopicCursor>,
    limit: usize,
) -> Result<TopicNotesPage, String> {
    let error = |e: rusqlite::Error| e.to_string();
    let topic: Option<(i64, String, i64)> = conn
        .query_row(
            "SELECT topic,tag,notes FROM topic_counts WHERE vault=?1 AND key=?2",
            params![vault, key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(error)?;
    let Some((topic, tag, total)) = topic else {
        return Ok(TopicNotesPage {
            tag: asked,
            total_notes: 0,
            items: Vec::new(),
            next_cursor: None,
        });
    };
    let more = (limit + 1) as i64;
    let read = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
    let rows: Vec<(String, String, String)> = match &cursor {
        None => conn
            .prepare_cached(MEMBER_PAGE_SQL)
            .map_err(error)?
            .query_map(params![topic, more], read)
            .map_err(error)?
            .collect::<Result<_, _>>()
            .map_err(error)?,
        Some(after) => conn
            .prepare_cached(MEMBER_PAGE_AFTER_SQL)
            .map_err(error)?
            .query_map(params![topic, more, after.title, after.path], read)
            .map_err(error)?
            .collect::<Result<_, _>>()
            .map_err(error)?,
    };
    notes_page(root, tag, total as usize, rows, limit)
}

/// The page of `rows` of id, path and title, one more than `limit` when there
/// are more.
fn notes_page(
    root: &Path,
    tag: String,
    total_notes: usize,
    rows: Vec<(String, String, String)>,
    limit: usize,
) -> Result<TopicNotesPage, String> {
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
        tag,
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

/// Counts a vault just opened beside everything else, so that the topics are
/// ready when they are first looked at.
/// A first index writes every row of a vault: counting stops for it, and
/// starts again when it ends.
pub(crate) fn pause_counting(conn: &Connection) -> store::Paused {
    let (paused, unmarked) = store::pause(conn);
    if let Err(error) = unmarked {
        log::warn!("topic counts: {error}");
    }
    paused
}

pub(crate) fn resume_counting(conn: &Connection, vault_id: &str, root: &Path) {
    if let Err(error) = store::counts(conn, vault_id, root) {
        log::warn!("topic counts: {error}");
    }
}

pub(crate) fn prepare_beside(app: &tauri::AppHandle) {
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("prism-topic-counts".into())
        .spawn(move || {
            let counted = crate::knowledge::current(&app).and_then(|scope| {
                let wanted = || crate::db::vault_is_active(&app, &scope.vault_id);
                crate::db::retry_busy(&wanted, || {
                    let conn = crate::db::init_db(&app)?;
                    // A first index counts when it ends.
                    if crate::vault_tree::first_index_pending(&conn, &scope.vault_id) {
                        return Ok(());
                    }
                    store::check_on_open(&conn, &scope.vault_id, &scope.root).map(|_| ())
                })
            });
            if let Err(error) = counted {
                log::warn!("topic counts: {error}");
            }
        });
    if let Err(error) = spawned {
        log::warn!("topic counts: {error}");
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
        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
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
        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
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
        // As every writer of these tables in the app does.
        mark(conn, path);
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

    /// A vault of real files in a database file.
    struct Stored {
        _dir: tempfile::TempDir,
        conn: Connection,
        vault: String,
        root: std::path::PathBuf,
    }

    impl Stored {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("vault");
            std::fs::create_dir(&root).unwrap();
            let root = std::fs::canonicalize(&root).unwrap();
            let conn = Database::open(&dir.path().join("topics.sqlite")).unwrap().conn;
            let vault = crate::knowledge::vault(&conn, &root).unwrap();
            Stored { _dir: dir, conn, vault, root }
        }

        fn path(&self, name: &str) -> String {
            crate::path_util::path_id(&self.root.join(name))
        }

        /// As the app saves a note with these tags.
        fn save(&self, name: &str, tags: &str) -> String {
            let path = self.path(name);
            let content = format!("---\ntags: [{tags}]\n---\nBody of {name}\n");
            std::fs::write(&path, &content).unwrap();
            crate::knowledge::sync(&self.conn, &self.vault, &path, &content).unwrap();
            crate::db::upsert_note(&self.conn, &path, name.trim_end_matches(".md"), &path, &[])
                .unwrap();
            crate::db::sync_note_tags(&self.conn, &path, &content).unwrap();
            path
        }

        fn summaries(&self, filter: Option<&str>) -> TopicSummariesPage {
            get_topic_summaries_for(
                &self.conn,
                &self.vault,
                &self.root,
                filter.map(str::to_string),
                None,
                None,
                None,
            )
            .unwrap()
        }

        /// The stored counts say what reading every tag says.
        fn check(&self, after: &str) {
            let (prefix, upper) = vault_path_range(&self.root);
            for filter in [None, Some("o"), Some("math"), Some("zzz")] {
                let scan = scan_vault_tags(&self.conn, &self.vault, &prefix, &upper, filter)
                    .unwrap();
                let mut expected: Vec<(String, String, usize)> = scan
                    .counts
                    .into_iter()
                    .map(|(key, (tag, count))| (key, tag, count))
                    .collect();
                expected.sort();
                let page = self.summaries(filter);
                let got: Vec<(String, usize)> = page
                    .items
                    .iter()
                    .map(|item| (item.tag.clone(), item.note_count))
                    .collect();
                let want: Vec<(String, usize)> =
                    expected.iter().map(|(_, tag, count)| (tag.clone(), *count)).collect();
                assert_eq!(got, want, "{after}, filter {filter:?}");
                assert_eq!(
                    page.total_tagged_notes, scan.total_tagged,
                    "{after}, filter {filter:?}"
                );
                for (key, tag, count) in expected {
                    self.check_notes(&key, &tag, count, after);
                }
            }
            assert!(
                store::counts(&self.conn, &self.vault, &self.root)
                    .unwrap()
                    .is_some_and(|counts| counts.current),
                "{after}: not read from the stored counts"
            );
        }

        /// Pages of one note at a time list each note of the topic once, by
        /// title.
        fn check_notes(&self, key: &str, tag: &str, count: usize, after: &str) {
            let mut titles = Vec::new();
            let mut cursor = None;
            loop {
                let page = get_topic_notes_for(
                    &self.conn,
                    &self.vault,
                    &self.root,
                    key.to_string(),
                    cursor,
                    Some(1),
                )
                .unwrap();
                assert_eq!((page.total_notes, page.tag.as_str()), (count, tag), "{after}");
                titles.extend(page.items.into_iter().map(|item| item.title.to_lowercase()));
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(titles.len(), count, "{after}: {key}");
            assert!(titles.is_sorted(), "{after}: {titles:?}");
        }
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let started = std::time::Instant::now();
        while !done() {
            assert!(started.elapsed().as_secs() < 60, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn stored_counts_follow_every_change() {
        let v = Stored::new();
        let a = v.save("a.md", "Physics, math");
        let b = v.save("b.md", "physics");
        v.save("c.md", "biology");
        v.check("first view");
        v.save("d.md", "math, Économie");
        v.check("a new note");
        v.save("a.md", "history");
        v.check("tags replaced");
        crate::knowledge::remove(&v.conn, &b).unwrap();
        v.check("a note removed");
        mark(&v.conn, &a);
        v.conn.execute("DELETE FROM notes WHERE id=?1", [&a]).unwrap();
        v.check("a note row deleted");
        // A rename moves the rows to the new path.
        let (old, new) = (v.path("c.md"), v.path("moved.md"));
        v.conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        for sql in [
            "UPDATE knowledge_notes SET path=?2, title='moved' WHERE path=?1",
            "UPDATE notes SET id=?2, path=?2, title='moved' WHERE id=?1",
            "UPDATE tags SET note_id=?2 WHERE note_id=?1",
        ] {
            v.conn.execute(sql, [&old, &new]).unwrap();
        }
        v.conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        mark(&v.conn, &old);
        mark(&v.conn, &new);
        v.check("a rename");
        v.save("e.md", "math");
        crate::db::rename_topic_tag_in_vault(&v.conn, &v.vault, &v.root, "math", "Algebra")
            .unwrap();
        v.check("a topic renamed");
        v.save("f.md", "algebra");
        crate::db::rename_topic_tag_in_vault(&v.conn, &v.vault, &v.root, "algebra", "ALGEBRA")
            .unwrap();
        v.check("a topic respelled");
    }

    #[test]
    fn stored_counts_follow_a_bulk_index() {
        let v = Stored::new();
        v.save("a.md", "physics");
        v.check("first view");
        for i in 0..30 {
            std::fs::write(v.root.join(format!("n{i}.md")), "---\ntags: [bulk, o]\n---\nx\n")
                .unwrap();
        }
        let scope = crate::knowledge::Scope {
            vault_id: v.vault.clone(),
            root: v.root.clone(),
            generation: "1".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&v.root, &v.conn, &scope, None).unwrap();
        v.check("indexed");
        assert!(v.summaries(None).total_tagged_notes >= 30);
    }

    #[test]
    fn rows_changed_without_this_code_are_counted_when_the_vault_is_opened() {
        let v = Stored::new();
        let a = v.save("a.md", "physics");
        let b = v.save("b.md", "Physics");
        v.check("first view");
        let open = || store::check_on_open(&v.conn, &v.vault, &v.root).unwrap();
        // As an older version of the app writes: nothing but the tables.
        let other = Connection::open(v._dir.path().join("topics.sqlite")).unwrap();
        // It logs an event for each save, as every version does.
        let write = |sql: &str, path: &str| {
            other.execute(sql, [path]).unwrap();
            other
                .execute(
                    "INSERT INTO knowledge_events(vault_id,kind,entity_id) VALUES(?1,'note_changed',?2)",
                    [&v.vault, path],
                )
                .unwrap();
        };
        write("INSERT INTO tags(note_id,tag_name) VALUES(?1,'@math')", &a);
        assert!(open(), "not compared");
        v.check("a tag added");
        assert!(!open(), "compared although nothing was written since");
        write("DELETE FROM tags WHERE note_id=?1 AND tag_name<>'physics'", &a);
        write("INSERT INTO tags(note_id,tag_name) VALUES(?1,'@late')", &b);
        open();
        v.check("a tag removed");
        // What the fingerprint cannot see is found once a day.
        for (sql, what) in [
            ("UPDATE tags SET tag_name='PHYSICS' WHERE note_id=?1 AND tag_name='physics'", "spelled anew"),
            ("UPDATE notes SET title='renamed' WHERE id=?1", "a title"),
            ("UPDATE knowledge_notes SET deleted=1 WHERE path=?1", "hidden"),
            ("UPDATE knowledge_notes SET deleted=0 WHERE path=?1", "shown again"),
            ("DELETE FROM tags WHERE note_id=?1", "all tags gone"),
        ] {
            write(sql, &a);
            v.conn.execute("UPDATE topic_vaults SET checked=0", []).unwrap();
            assert!(open(), "{what}");
            v.check(what);
        }
    }

    #[test]
    fn a_difference_that_cannot_be_marked_is_not_passed_over() {
        let v = Stored::new();
        let a = v.save("a.md", "physics");
        v.check("first view");
        v.conn
            .execute("INSERT INTO tags(note_id,tag_name) VALUES(?1,'math')", [&a])
            .unwrap();
        let vault: i64 = v
            .conn
            .query_row("SELECT vault FROM topic_vaults WHERE vault_id=?1", [&v.vault], |r| r.get(0))
            .unwrap();
        let other = Connection::open(v._dir.path().join("topics.sqlite")).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        v.conn.busy_timeout(std::time::Duration::from_millis(20)).unwrap();
        let error = store::compare(&v.conn, vault, &v.vault, &super::vault_path_range(&v.root))
            .expect_err("the difference was dropped");
        assert!(crate::db::is_busy(&error), "{error}");
    }

    #[test]
    fn every_way_of_changing_notes_keeps_the_counts() {
        let v = Stored::new();
        let scope = crate::knowledge::Scope {
            vault_id: v.vault.clone(),
            root: v.root.clone(),
            generation: "1".into(),
        };
        std::fs::create_dir(v.root.join("F")).unwrap();
        std::fs::create_dir(v.root.join("M")).unwrap();
        for (name, tags) in [
            ("a.md", "alpha, common"),
            ("b.md", "Beta, common"),
            ("F/one.md", "folder, common"),
            ("F/two.md", "folder"),
            ("M/m.md", "moved, common"),
        ] {
            std::fs::write(v.root.join(name), format!("---\ntags: [{tags}]\n---\nbody {name}\n"))
                .unwrap();
        }
        let index = || {
            crate::engine::indexer::index_vault_with_conn(&v.root, &v.conn, &scope, None).unwrap()
        };
        index();
        v.check("first index");
        v.save("c.md", "gamma, common");
        v.check("save");
        v.save("c.md", "delta");
        v.check("retag");

        let router = crate::relocation::PathRouter::default();
        let relocate = |kind: &str, old: &str, new: &str| {
            let done =
                crate::relocation::register_relocation(&v.conn, &scope, &router, kind, old, new)
                    .unwrap();
            crate::relocation::run_relocation_job(
                &v.conn,
                &scope.vault_id,
                &scope.root,
                &router,
                done.row,
                &|_| {},
            )
            .unwrap();
        };
        relocate("note", "a.md", "z.md");
        v.check("note renamed");
        relocate("folder", "F", "G");
        v.check("folder moved");
        std::fs::rename(v.root.join("M"), v.root.join("N")).unwrap();
        crate::vault_tree::move_folder_tree_rows(
            &v.conn,
            &crate::vault_tree::vault_root_key(&v.root),
            &v.path("M"),
            &v.path("N"),
            "M",
            "N",
        )
        .unwrap();
        v.check("folder renamed");

        std::fs::remove_file(v.root.join("b.md")).unwrap();
        crate::purge_deleted_note_rows(&v.conn, &v.path("b.md"));
        v.check("note deleted");
        std::fs::remove_dir_all(v.root.join("G")).unwrap();
        for name in ["one.md", "two.md"] {
            crate::purge_deleted_note_rows(&v.conn, &v.path(&format!("G/{name}")));
        }
        v.check("folder deleted");

        // Writes, moves and creations the app can take back.
        use crate::knowledge::operations::{apply, capture, undo};
        let file = v.root.join("z.md").to_string_lossy().to_string();
        let old = std::fs::read_to_string(&file).unwrap();
        for (tool, source, destination, before, after) in [
            ("edit_note", file.clone(), None, old.clone(), "---\ntags: [edited]\n---\n".to_string()),
            (
                "create_note",
                v.root.join("new.md").to_string_lossy().to_string(),
                None,
                String::new(),
                "---\ntags: [published, common]\n---\n".to_string(),
            ),
            (
                "rename_note",
                file.clone(),
                Some(v.root.join("y.md").to_string_lossy().to_string()),
                old.clone(),
                old.clone(),
            ),
        ] {
            let m = capture(&v.conn, &scope, tool, &source, destination, &before, &after).unwrap();
            let id = apply(&v.conn, &scope, &m).unwrap();
            v.check(tool);
            undo(&v.conn, &scope, &id).unwrap();
            v.check(&format!("{tool} undone"));
        }

        crate::db::rename_topic_tag_in_vault(&v.conn, &v.vault, &v.root, "common", "shared")
            .unwrap();
        v.check("topic renamed");

        std::fs::write(v.root.join("N/m.md"), "---\ntags: [rescanned, longer]\n---\nchanged\n")
            .unwrap();
        std::fs::remove_file(v.root.join("z.md")).unwrap();
        index();
        v.check("rescan with a changed and a removed file");
    }

    #[test]
    fn many_changes_are_counted_beside_the_reader() {
        let v = Stored::new();
        v.save("a.md", "physics");
        v.check("first view");
        let prefix = vault_path_range(&v.root).0;
        v.conn
            .execute_batch(&format!(
                "BEGIN;
                 WITH RECURSIVE c(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM c WHERE i<5000)
                 INSERT INTO notes(id,title,path,updated_at,parent_rel)
                 SELECT '{prefix}n'||i,'n'||i,'{prefix}n'||i,0,'' FROM c;
                 INSERT INTO tags(note_id,tag_name)
                 SELECT id,'@many' FROM notes WHERE title GLOB 'n*';
                 INSERT INTO topic_dirty SELECT id FROM notes WHERE title GLOB 'n*';
                 COMMIT;"
            ))
            .unwrap();
        // The counts as they were, at once.
        assert_eq!(v.summaries(None).total_tagged_notes, 1);
        wait_until("never counted", || v.summaries(None).total_tagged_notes == 5001);
        wait_until("still counting", || !store::counting_beside(&v.conn, &v.vault));
        assert_eq!(v.summaries(None).total_topics, 2);
    }

    unsafe extern "C" fn count_step(steps: *mut std::ffi::c_void) -> std::ffi::c_int {
        *steps.cast::<u64>() += 1;
        0
    }

    #[test]
    fn a_page_of_topics_costs_the_same_with_more_notes() {
        let steps = |notes: usize| {
            let v = Stored::new();
            let prefix = vault_path_range(&v.root).0;
            v.conn
                .execute_batch(&format!(
                    "BEGIN;
                     WITH RECURSIVE c(i) AS
                        (VALUES(1) UNION ALL SELECT i+1 FROM c WHERE i<{notes})
                     INSERT INTO notes(id,title,path,updated_at,parent_rel)
                     SELECT '{prefix}n'||i,'n'||i,'{prefix}n'||i,0,'' FROM c;
                     INSERT INTO tags(note_id,tag_name) SELECT id,'@one' FROM notes;
                     COMMIT;"
                ))
                .unwrap();
            wait_until("never counted", || v.summaries(None).total_tagged_notes == notes);
            wait_until("still counting", || !store::counting_beside(&v.conn, &v.vault));
            // As after a restart: nothing in memory.
            topic_cache()
                .lock()
                .unwrap()
                .remove(&cache_identity(&v.conn, &v.vault).unwrap().0);
            let mut count = 0u64;
            unsafe {
                rusqlite::ffi::sqlite3_progress_handler(
                    v.conn.handle(),
                    1,
                    Some(count_step),
                    (&mut count as *mut u64).cast(),
                );
            }
            let page = v.summaries(Some("one"));
            unsafe {
                rusqlite::ffi::sqlite3_progress_handler(v.conn.handle(), 0, None, std::ptr::null_mut());
            }
            assert_eq!(page.total_tagged_notes, notes);
            count
        };
        let (small, large) = (steps(100), steps(4_000));
        assert!(large <= small + 20, "{small} steps, then {large}");
    }

    /// PRISM_TOPICS_DB names a database that this may write to: a copy.
    #[test]
    #[ignore]
    fn topic_store_probe() {
        let path = std::env::var("PRISM_TOPICS_DB").expect("PRISM_TOPICS_DB");
        let conn = Database::open(Path::new(&path)).unwrap().conn;
        let (vault, root): (String, String) = conn
            .query_row("SELECT id,root FROM knowledge_vaults LIMIT 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let root = std::path::PathBuf::from(root);
        let forget = || {
            topic_cache()
                .lock()
                .unwrap()
                .remove(&cache_identity(&conn, &vault).unwrap().0);
        };
        let time = |what: &str, work: &dyn Fn() -> String| {
            let started = std::time::Instant::now();
            let said = work();
            println!("{what}: {:?} {said}", started.elapsed());
        };
        let summaries = |filter: Option<&str>| {
            forget();
            let page = get_topic_summaries_for(
                &conn,
                &vault,
                &root,
                filter.map(str::to_string),
                None,
                None,
                None,
            )
            .unwrap();
            format!(
                "({} topics, {} notes)",
                page.total_topics, page.total_tagged_notes
            )
        };
        conn.execute_batch(
            "DROP TABLE IF EXISTS topic_vaults; DROP TABLE IF EXISTS topic_members;
             DROP TABLE IF EXISTS topic_counts; DROP TABLE IF EXISTS topic_dirty;
             DROP TABLE IF EXISTS topic_ids; DROP TABLE IF EXISTS topic_state;",
        )
        .unwrap();
        let used = || -> i64 {
            conn.query_row(
                "SELECT (p.page_count-f.freelist_count)*s.page_size
                 FROM pragma_page_count p, pragma_freelist_count f, pragma_page_size s",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        let before = used();
        time("first view with nothing stored, then all counted", &|| {
            let ((), longest) = with_writer_waiting(&path, || {
                summaries(None);
                wait_until_long(|| !store::counting_beside(&conn, &vault));
            });
            format!("(longest writer wait {longest:?})")
        });
        let tagged: i64 = conn
            .query_row("SELECT tagged FROM topic_vaults", [], |r| r.get(0))
            .unwrap();
        println!(
            "{} bytes a tagged note ({tagged} tagged)",
            (used() - before) / tagged.max(1)
        );
        time("summaries, stored", &|| summaries(None));
        time("filter, stored", &|| summaries(Some("topic1")));
        let top = get_topic_summaries_for(
            &conn,
            &vault,
            &root,
            None,
            Some("notes".into()),
            None,
            Some(15),
        )
        .unwrap();
        time("notes of 15 topics, one after another", &|| {
            for item in &top.items {
                get_topic_notes_for(&conn, &vault, &root, item.tag.clone(), None, None).unwrap();
            }
            format!("(largest {})", top.items[0].note_count)
        });
    }

    /// What `work` returns, and the longest a writer found the database taken
    /// while it ran.
    fn with_writer_waiting<T>(path: &str, work: impl FnOnce() -> T) -> (T, std::time::Duration) {
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = {
            let (done, path) = (done.clone(), path.to_string());
            std::thread::spawn(move || {
                let conn = Connection::open(path).unwrap();
                conn.busy_timeout(std::time::Duration::ZERO).unwrap();
                let (mut longest, mut since) = (std::time::Duration::ZERO, None);
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    if conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK").is_ok() {
                        since = None;
                    } else {
                        let from = *since.get_or_insert_with(std::time::Instant::now);
                        longest = longest.max(from.elapsed());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                longest
            })
        };
        let out = work();
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        (out, writer.join().unwrap())
    }

    /// What keeping the counts adds to large writes: each with nothing marked,
    /// then with marking.
    #[test]
    #[ignore]
    fn topic_marking_costs() {
        let notes: usize = std::env::var("PRISM_COST_NOTES")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(10_000);
        for marked in [false, true, false, true] {
            let v = Stored::new();
            for folder in ["F", "R"] {
                std::fs::create_dir(v.root.join(folder)).unwrap();
            }
            let write = |folder: &str, i: usize, body: &str| {
                std::fs::write(
                    v.root.join(format!("{folder}/note {i}.md")),
                    format!("---\ntags: [a{}, b{}, c{}]\n---\n{body} {i}\n", i % 7, i % 50, i % 3),
                )
                .unwrap();
            };
            for i in 0..notes {
                write("F", i, "Body");
            }
            for i in 0..notes / 2 {
                write("R", i, "Body");
            }
            let scope = crate::knowledge::Scope {
                vault_id: v.vault.clone(),
                root: v.root.clone(),
                generation: "1".into(),
            };
            let database = v._dir.path().join("topics.sqlite");
            let time = |what: &str, work: &mut dyn FnMut()| {
                let started = std::time::Instant::now();
                let ((), longest) = with_writer_waiting(database.to_str().unwrap(), work);
                println!(
                    "marked={marked} {what}: {:?}, longest writer wait {longest:?}",
                    started.elapsed()
                );
            };
            let index = || {
                crate::engine::indexer::index_vault_with_conn(&v.root, &v.conn, &scope, None)
                    .unwrap();
            };
            if marked {
                v.summaries(None);
            }
            time("first index", &mut || index());
            let counted = || {
                wait_until_long(|| !v.summaries(None).counting);
                wait_until_long(|| !store::counting_beside(&v.conn, &v.vault));
            };
            if marked {
                counted();
            }
            // Nothing is marked while this is held.
            let _off = (!marked).then(|| pause_counting(&v.conn));
            time("200 saves", &mut || {
                for i in 0..200 {
                    v.save(&format!("saved {i}.md"), "a1, b2");
                }
            });
            let router = crate::relocation::PathRouter::default();
            time("folder move", &mut || {
                let done = crate::relocation::register_relocation(
                    &v.conn, &scope, &router, "folder", "F", "G",
                )
                .unwrap();
                crate::relocation::run_relocation_job(
                    &v.conn,
                    &scope.vault_id,
                    &scope.root,
                    &router,
                    done.row,
                    &|_| {},
                )
                .unwrap();
            });
            // Body and tags both change, so every one of them is marked.
            for i in 0..notes / 2 {
                std::fs::write(
                    v.root.join(format!("R/note {i}.md")),
                    format!("---\ntags: [a{}, c{}, new{}]\n---\nChanged body {i}, longer\n", i % 7, i % 3, i % 40),
                )
                .unwrap();
            }
            time("rescan of the changed half", &mut || index());
            std::fs::remove_dir_all(v.root.join("G")).unwrap();
            time("folder delete", &mut || {
                for i in 0..notes {
                    crate::purge_deleted_note_rows(&v.conn, &v.path(&format!("G/note {i}.md")));
                }
            });
            if marked {
                drop(_off);
                time("counted afterwards", &mut || counted());
                v.check("at the end");
            }
        }
    }

    fn wait_until_long(done: impl Fn() -> bool) {
        while !done() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[test]
    fn counting_a_saved_note_costs_the_same_with_more_notes() {
        let steps = |notes: usize| {
            let v = Stored::new();
            let prefix = vault_path_range(&v.root).0;
            v.conn
                .execute_batch(&format!(
                    "BEGIN;
                     WITH RECURSIVE c(i) AS
                        (VALUES(1) UNION ALL SELECT i+1 FROM c WHERE i<{notes})
                     INSERT INTO notes(id,title,path,updated_at,parent_rel)
                     SELECT '{prefix}n'||i,'n'||i,'{prefix}n'||i,0,'' FROM c;
                     INSERT INTO tags(note_id,tag_name) SELECT id,'@t'||(rowid%20) FROM notes;
                     COMMIT;"
                ))
                .unwrap();
            wait_until("never counted", || v.summaries(None).total_tagged_notes == notes);
            wait_until("still counting", || !store::counting_beside(&v.conn, &v.vault));
            v.conn
                .execute(
                    "INSERT INTO tags(note_id,tag_name) VALUES(?1,'@new')",
                    [format!("{prefix}n1")],
                )
                .unwrap();
            mark(&v.conn, &format!("{prefix}n1"));
            let mut count = 0u64;
            unsafe {
                rusqlite::ffi::sqlite3_progress_handler(
                    v.conn.handle(),
                    1,
                    Some(count_step),
                    (&mut count as *mut u64).cast(),
                );
            }
            store::counts(&v.conn, &v.vault, &v.root).unwrap();
            unsafe {
                rusqlite::ffi::sqlite3_progress_handler(v.conn.handle(), 0, None, std::ptr::null_mut());
            }
            assert_eq!(v.summaries(None).total_topics, 21);
            count
        };
        let (small, large) = (steps(100), steps(4_000));
        assert!(large <= small + 100, "{small} steps, then {large}");
    }

    fn fill(v: &Stored, notes: usize, tags: &[&str]) -> String {
        let prefix = vault_path_range(&v.root).0;
        v.conn
            .execute_batch(&format!(
                "BEGIN;
                 WITH RECURSIVE c(i) AS
                    (VALUES(1) UNION ALL SELECT i+1 FROM c WHERE i<{notes})
                 INSERT INTO notes(id,title,path,updated_at,parent_rel)
                 SELECT '{prefix}projects and areas/reading/a note with a title '||(10000+i)||'.md',
                        'a note with a title '||(10000+i), 'p'||i, 0, '' FROM c;
                 COMMIT;"
            ))
            .unwrap();
        for tag in tags {
            v.conn
                .execute("INSERT INTO tags(note_id,tag_name) SELECT id,?1 FROM notes", [tag])
                .unwrap();
        }
        prefix
    }

    #[test]
    fn a_first_index_marks_nothing_and_is_counted_when_it_ends() {
        let v = Stored::new();
        assert_eq!(v.summaries(None).total_topics, 0);
        for i in 0..30 {
            std::fs::write(v.root.join(format!("n{i}.md")), "---\ntags: [first, o]\n---\nx\n")
                .unwrap();
        }
        v.conn
            .execute_batch(
                "CREATE TEMP TABLE seen(triggers INTEGER);
                 CREATE TEMP TRIGGER watch AFTER INSERT ON main.tags BEGIN
                     INSERT INTO seen SELECT count(*) FROM main.topic_dirty;
                 END;",
            )
            .unwrap();
        let scope = crate::knowledge::Scope {
            vault_id: v.vault.clone(),
            root: v.root.clone(),
            generation: "1".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&v.root, &v.conn, &scope, None).unwrap();
        let during: (i64, i64) = v
            .conn
            .query_row("SELECT count(*),max(triggers) FROM seen", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(during, (60, 0));
        let counted: i64 = v
            .conn
            .query_row("SELECT tagged FROM topic_vaults", [], |r| r.get(0))
            .unwrap();
        assert_eq!(counted, 30, "counted when the index ended");
        v.check("first index");
        v.save("later.md", "first");
        v.check("a save after it");
    }

    #[test]
    fn a_look_at_topics_during_a_first_index_marks_nothing() {
        let v = Stored::new();
        v.save("a.md", "physics");
        v.check("first view");
        let dirty = || -> i64 {
            v.conn
                .query_row("SELECT count(*) FROM topic_dirty", [], |r| r.get(0))
                .unwrap()
        };
        let paused = pause_counting(&v.conn);
        v.save("b.md", "physics");
        let during = v.summaries(None);
        assert_eq!((dirty(), during.counting), (0, true));
        assert_eq!(during.total_tagged_notes, 1, "the counts as they were");
        drop(paused);
        v.check("after it");
    }

    #[test]
    fn the_first_count_marks_a_large_vault_in_pages() {
        let v = Stored::new();
        fill(&v, 1_000, &["@one"]);
        let mut commits = 0u64;
        unsafe {
            rusqlite::ffi::sqlite3_commit_hook(
                v.conn.handle(),
                Some(count_step),
                (&mut commits as *mut u64).cast(),
            );
        }
        store::mark_all(&v.conn, &v.vault, &v.root).unwrap();
        unsafe {
            rusqlite::ffi::sqlite3_commit_hook(v.conn.handle(), None, std::ptr::null_mut());
        }
        assert!(commits >= 10, "{commits} commits");
        let marked: i64 = v
            .conn
            .query_row("SELECT count(*) FROM topic_dirty", [], |r| r.get(0))
            .unwrap();
        assert_eq!(marked, 1_000);
    }

    #[test]
    fn a_large_first_count_is_said_to_be_running_and_not_read_from_the_tags() {
        let v = Stored::new();
        fill(&v, 5_000, &["@one"]);
        let first = v.summaries(None);
        assert!(first.counting);
        wait_until("never counted", || !v.summaries(None).counting);
        assert_eq!(v.summaries(None).total_tagged_notes, 5_000);
    }

    #[test]
    fn stored_counts_take_few_bytes_a_note() {
        let v = Stored::new();
        let notes = 4_000;
        fill(&v, notes, &["@physics", "@reading-list", "@year-2026"]);
        let used = || -> i64 {
            v.conn
                .query_row(
                    "SELECT (p.page_count-f.freelist_count)*s.page_size
                     FROM pragma_page_count p, pragma_freelist_count f, pragma_page_size s",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        let before = used();
        wait_until("never counted", || {
            let page = v.summaries(None);
            !page.counting && page.total_tagged_notes == notes
                && !store::counting_beside(&v.conn, &v.vault)
        });
        let each = (used() - before) / notes as i64;
        println!("{each} bytes a note with three tags");
        assert!(each <= 550, "{each} bytes a note");
    }

    #[test]
    fn the_spelling_of_a_topic_is_that_of_its_first_note() {
        let v = Stored::new();
        v.save("c.md", "PHYSICS");
        v.check("one");
        v.save("a.md", "Physics");
        v.check("an earlier note");
        v.save("b.md", "physics");
        v.check("a note between");
        v.save("a.md", "other");
        v.check("the first left");
        v.save("b.md", "other");
        v.check("and the next");
        v.save("a.md", "physics");
        v.check("back first");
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
