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
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPage {
    pub items: Vec<SearchHit>,
    pub degraded: Option<String>,
    pub next_offset: Option<usize>,
}
pub(crate) fn fts_query(text: &str) -> String {
    text.split_whitespace()
        .take(32)
        .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ")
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
    c.query_row(
        "SELECT n.id,n.title FROM knowledge_notes n
         WHERE n.path=?1 AND n.vault_id=?2 AND n.deleted=0
           AND (?3 IS NULL OR instr(n.path,rtrim(?3,'/')||'/')=1)
           AND (?4 IS NULL OR EXISTS(
               SELECT 1 FROM tags t
               WHERE t.note_id=n.path
                 AND lower(trim(ltrim(t.tag_name,'@# ')))=?4))",
        params![path, vault, q.folder, tag],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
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

pub fn lexical(c: &Connection, vault: &str, q: &SearchQuery) -> Result<Vec<SearchHit>, String> {
    let tag_normalized = q
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|tag| !tag.trim_matches(['@', '#', ' ']).is_empty())
        .map(|_| normalized_tag(q.tag.as_deref().unwrap_or("")));
    if q.text.trim().is_empty() {
        let Some(tag) = tag_normalized else {
            return Ok(vec![]);
        };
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
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        return Ok(rows);
    }
    let mut stmt=c.prepare("WITH matches AS MATERIALIZED (SELECT n.id AS note_id,f.block_id,n.path,n.title,snippet(knowledge_fts,3,'','', ' … ',36) AS excerpt,bm25(knowledge_fts,0,0,3,1) AS relevance FROM knowledge_fts f JOIN knowledge_notes n ON n.id=f.note_id WHERE knowledge_fts MATCH ?1 AND n.vault_id=?2 AND n.deleted=0 AND (?3 IS NULL OR instr(n.path,rtrim(?3,'/')||'/')=1) AND (?4 IS NULL OR EXISTS(SELECT 1 FROM tags t WHERE t.note_id=n.path AND lower(trim(ltrim(t.tag_name,'@# ')))=?4))), ranked AS (SELECT *,row_number() OVER (PARTITION BY note_id ORDER BY relevance,block_id) AS block_rank FROM matches) SELECT note_id,block_id,path,title,excerpt,relevance FROM ranked WHERE block_rank=1 ORDER BY relevance,note_id,block_id LIMIT 1000").map_err(|e|e.to_string())?;
    let result = stmt
        .query_map(params![fts_query(&q.text), vault, q.folder, tag_normalized], |r| {
            Ok(SearchHit {
                note_id: r.get(0)?,
                block_id: r.get(1)?,
                path: r.get(2)?,
                title: r.get(3)?,
                snippet: r.get(4)?,
                lexical: Some(r.get(5)?),
                semantic: None,
                score: 0.0,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(result)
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
        let lex = lexical(&c, &scope.vault_id, &query)?;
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
    fn fts_escapes_syntax() {
        assert_eq!(fts_query("OR x:y"), "\"OR\" AND \"x:y\"");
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
            }
        }
        let r = fuse(vec![hit("a"), hit("b")], vec![hit("b")]);
        assert_eq!(r[0].note_id, "b");
    }
}

/// Compatibility projection consumed by both existing graph renderers.
pub fn graph(c: &Connection, vault: &str) -> Result<crate::db::GraphPayload, String> {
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
    Ok(crate::db::GraphPayload { nodes, links })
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
    let mut stmt=c.prepare("SELECT DISTINCT n.path,n.title,e.start_line FROM knowledge_edges e JOIN knowledge_notes n ON n.id=e.source JOIN knowledge_notes t ON t.vault_id=n.vault_id AND t.path=?2 WHERE n.vault_id=?1 AND n.deleted=0 AND t.deleted=0 AND (e.target_ref=t.path OR e.target_ref=t.title COLLATE NOCASE OR EXISTS(SELECT 1 FROM aliases a WHERE a.note_id=t.path AND a.alias=e.target_ref COLLATE NOCASE)) ORDER BY n.path,e.start_line").map_err(|e|e.to_string())?;
    let out = stmt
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
        }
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
