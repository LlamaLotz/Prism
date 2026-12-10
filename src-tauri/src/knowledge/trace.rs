//! Best-effort retrieval trace used by the graph UI.
//!
//! Events are telemetry only: command responses remain authoritative. No note
//! text is included in an event, only IDs, titles, headings and scores.

use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

pub const TRACE_EVENT: &str = "retrieval-trace";
pub const TRACE_VERSION: u32 = 1;
pub const MAX_TRACE_NODES: usize = 20;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceNode {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_path: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceEdge {
    pub source: String,
    pub target: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetrievalTraceEvent {
    pub version: u32,
    pub trace_id: String,
    pub seq: u64,
    pub phase: String,
    pub at_ms: u64,
    pub level: String,
    pub query_anchor: Option<String>,
    pub nodes: Vec<TraceNode>,
    pub edges: Vec<TraceEdge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<BTreeMap<String, usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct TraceCursor {
    next: u64,
    touched: Instant,
}

static TRACE_CURSORS: OnceLock<Mutex<HashMap<String, TraceCursor>>> = OnceLock::new();

fn trace_cursors() -> &'static Mutex<HashMap<String, TraceCursor>> {
    TRACE_CURSORS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `seq` is monotonic per traceId across every command that shares the trace
/// (plan_retrieval + multiple agent_call_tool calls). A per-recorder counter
/// would restart at 0 for each tool call and the frontend would drop events.
fn next_trace_seq(id: &str) -> u64 {
    let mut cursors = trace_cursors().lock().unwrap();
    let now = Instant::now();
    if cursors.len() > 256 {
        cursors.retain(|_, cursor| now.duration_since(cursor.touched) < Duration::from_secs(600));
    }
    let cursor = cursors
        .entry(id.to_string())
        .or_insert_with(|| TraceCursor {
            next: 0,
            touched: now,
        });
    let seq = cursor.next;
    cursor.next += 1;
    cursor.touched = now;
    seq
}

pub struct TraceRecorder {
    id: String,
    app: Option<AppHandle>,
    started: Instant,
    events: Vec<RetrievalTraceEvent>,
}

impl TraceRecorder {
    pub fn new(id: impl Into<String>, app: Option<AppHandle>) -> Self {
        Self {
            id: id.into(),
            app,
            started: Instant::now(),
            events: Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn emit(
        &mut self,
        phase: &str,
        level: &str,
        query_anchor: Option<String>,
        nodes: Vec<TraceNode>,
        edges: Vec<TraceEdge>,
        selected: Option<Vec<String>>,
        counts: Option<BTreeMap<String, usize>>,
        summary: Option<String>,
        done: bool,
        error: Option<String>,
    ) {
        let event = RetrievalTraceEvent {
            version: TRACE_VERSION,
            trace_id: self.id.clone(),
            seq: next_trace_seq(&self.id),
            phase: phase.into(),
            at_ms: self.started.elapsed().as_millis() as u64,
            level: level.into(),
            query_anchor,
            nodes,
            edges,
            selected,
            counts,
            summary,
            done,
            error,
        };
        if let Some(app) = &self.app {
            let _ = app.emit(TRACE_EVENT, &event);
        }
        self.events.push(event);
    }

    pub fn events(&self) -> &[RetrievalTraceEvent] {
        &self.events
    }
}

/// Emits a step when tracing is enabled. Callers keep the same control flow
/// whether or not a trace ID was supplied.
#[allow(clippy::too_many_arguments)]
pub fn emit_step(
    trace: &mut Option<TraceRecorder>,
    phase: &str,
    level: &str,
    query_anchor: Option<String>,
    nodes: Vec<TraceNode>,
    edges: Vec<TraceEdge>,
    selected: Option<Vec<String>>,
    counts: Option<BTreeMap<String, usize>>,
    summary: Option<&str>,
    done: bool,
    error: Option<String>,
) {
    if let Some(t) = trace.as_mut() {
        t.emit(
            phase,
            level,
            query_anchor,
            nodes,
            edges,
            selected,
            counts,
            summary.map(str::to_string),
            done,
            error,
        );
    }
}

pub fn note_node(path: &str, title: &str, score: Option<f32>, reason: &str) -> TraceNode {
    TraceNode {
        id: path.into(),
        kind: "note".into(),
        title: title.into(),
        note_path: Some(path.into()),
        block_id: None,
        parent_id: None,
        page: None,
        heading_path: None,
        score,
        reason: Some(reason.into()),
    }
}

pub fn block_node(
    note_path: &str,
    block_id: &str,
    title: &str,
    heading_path: Vec<String>,
    score: Option<f32>,
    reason: &str,
) -> TraceNode {
    TraceNode {
        id: format!("{note_path}#{block_id}"),
        kind: "block".into(),
        title: title.into(),
        note_path: Some(note_path.into()),
        block_id: Some(block_id.into()),
        parent_id: Some(note_path.into()),
        page: None,
        heading_path: if heading_path.is_empty() {
            None
        } else {
            Some(heading_path)
        },
        score,
        reason: Some(reason.into()),
    }
}

pub fn query_node(trace_id: &str, query: &str) -> TraceNode {
    let title: String = query.chars().take(80).collect();
    TraceNode {
        id: format!("query:{trace_id}"),
        kind: "query".into(),
        title: if title.is_empty() {
            "Query".into()
        } else {
            title
        },
        note_path: None,
        block_id: None,
        parent_id: None,
        page: None,
        heading_path: None,
        score: None,
        reason: None,
    }
}

pub fn external_node(id: &str, title: &str) -> TraceNode {
    TraceNode {
        id: id.into(),
        kind: "external".into(),
        title: title.into(),
        note_path: None,
        block_id: None,
        parent_id: None,
        page: None,
        heading_path: None,
        score: None,
        reason: Some("pending-link".into()),
    }
}

pub fn edge(source: &str, target: &str, kind: &str, score: Option<f32>) -> TraceEdge {
    TraceEdge {
        source: source.into(),
        target: target.into(),
        kind: kind.into(),
        score,
    }
}

pub fn heading_strings(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorder_sequences_and_closes() {
        let mut trace = Some(TraceRecorder::new("trace-1", None));
        emit_step(
            &mut trace,
            "query",
            "note",
            Some("/v/a.md".into()),
            vec![note_node("/v/a.md", "A", None, "query")],
            vec![],
            None,
            None,
            Some("Reading context"),
            false,
            None,
        );
        emit_step(
            &mut trace,
            "done",
            "note",
            Some("/v/a.md".into()),
            vec![],
            vec![],
            Some(vec!["/v/a.md".into()]),
            None,
            None,
            true,
            None,
        );
        let recorder = trace.expect("trace enabled");
        let events = recorder.events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].seq, 0);
        assert_eq!(events[1].seq, 1);
        assert!(events[1].done);
        assert_eq!(events[0].version, 1);
    }

    #[test]
    fn sequence_is_shared_across_recorders_for_the_same_trace() {
        let id = format!("shared-seq-{}", std::process::id());
        let mut first = TraceRecorder::new(&id, None);
        first.emit(
            "query",
            "note",
            None,
            vec![],
            vec![],
            None,
            None,
            None,
            false,
            None,
        );
        let mut second = TraceRecorder::new(&id, None);
        second.emit(
            "tool_read",
            "block",
            None,
            vec![],
            vec![],
            None,
            None,
            None,
            false,
            None,
        );
        let first_seq = first.events()[0].seq;
        assert_eq!(second.events()[0].seq, first_seq + 1);
    }

    #[test]
    fn block_ids_are_parent_qualified() {
        let node = block_node(
            "/v/book.md",
            "p42-abc",
            "Book",
            vec!["Chapter 3".into()],
            Some(0.8),
            "read",
        );
        assert_eq!(node.id, "/v/book.md#p42-abc");
        assert_eq!(node.parent_id.as_deref(), Some("/v/book.md"));
        assert_eq!(node.kind, "block");
        let value = serde_json::to_value(&node).unwrap();
        assert_eq!(value["notePath"], "/v/book.md");
        assert_eq!(value["blockId"], "p42-abc");
        assert_eq!(value["parentId"], "/v/book.md");
        assert_eq!(value["headingPath"][0], "Chapter 3");
    }

    #[test]
    fn event_serializes_contract_camel_case_and_null_anchor() {
        let mut trace = Some(TraceRecorder::new("trace-json", None));
        emit_step(
            &mut trace,
            "query",
            "note",
            None,
            vec![note_node("/v/a.md", "A", None, "query")],
            vec![edge("/v/a.md", "/v/b.md", "semantic", Some(0.8))],
            None,
            Some(BTreeMap::from([("lexical".to_string(), 1)])),
            Some("Reading context"),
            false,
            None,
        );
        let recorder = trace.expect("trace enabled");
        let value = serde_json::to_value(&recorder.events()[0]).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["traceId"], "trace-json");
        assert_eq!(value["seq"], 0);
        assert_eq!(value["phase"], "query");
        assert_eq!(value["level"], "note");
        assert_eq!(value["queryAnchor"], serde_json::Value::Null);
        assert_eq!(value["nodes"][0]["kind"], "note");
        assert_eq!(value["nodes"][0]["id"], "/v/a.md");
        assert_eq!(value["edges"][0]["kind"], "semantic");
        let score = value["edges"][0]["score"].as_f64().expect("edge score");
        assert!((score - 0.8).abs() < 1e-6, "edge score {score}");
        assert_eq!(value["counts"]["lexical"], 1);
        assert_eq!(value["done"], false);
    }
}
