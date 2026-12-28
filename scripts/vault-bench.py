#!/usr/bin/env python3
"""Prism vault scale benchmark harness.

Phase 0 tooling for the 1M-note plan. It is dependency-free (stdlib only) and
prints a JSON summary so measurements can be compared across runs.

Commands
--------
  generate DIR --notes N             write a deterministic synthetic vault
  scan DIR                           walk + stat markdown files
  sqlite-probe DB --notes N          seed catalog/FTS rows and time queries
  all --work DIR --notes N           run all three on a fresh fixture

Examples
--------
  python3 scripts/vault-bench.py scan --vault /home/shiva/mac/projects/PrismVault/BulkNotes
  python3 scripts/vault-bench.py sqlite-probe --db /tmp/prism-bench/1m.db --notes 1000000 --blocks-per-note 2
  python3 scripts/vault-bench.py all --work /tmp/prism-bench --notes 100000
"""
from __future__ import annotations

import argparse
import json
import os
import random
import sqlite3
import statistics
import sys
import time
from pathlib import Path

WORDS = [
    "quantum", "mechanics", "history", "biology", "ocean", "forest", "signal",
    "network", "garden", "energy", "climate", "river", "music", "theory",
    "design", "bridge", "market", "memory", "system", "light", "gravity",
    "crystal", "archive", "motion", "field", "planet", "enzyme", "circuit",
    "policy", "culture", "language", "student", "method", "model", "atlas",
    "horizon", "vessel", "mineral", "pattern", "engine", "kernel", "orbit",
]


def human_bytes(n: int) -> str:
    value = float(n)
    for unit in ("B", "KB", "MB", "GB", "TB"):
        if value < 1024 or unit == "TB":
            return f"{value:.1f} {unit}"
        value /= 1024


def percentile(values: list[float], pct: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    idx = min(len(ordered) - 1, max(0, int(round((pct / 100.0) * (len(ordered) - 1)))))
    return ordered[idx]


def run_timed(fn):
    t0 = time.perf_counter()
    result = fn()
    return result, (time.perf_counter() - t0) * 1000.0


def make_title(index: int) -> str:
    a = WORDS[index % len(WORDS)]
    b = WORDS[(index * 7 + 3) % len(WORDS)]
    c = WORDS[(index * 13 + 11) % len(WORDS)]
    return f"{a.title()} {b} {c} {index}"


def make_body(title: str, index: int, target_bytes: int) -> str:
    rng = random.Random(index)
    lines = [f"# {title}", ""]
    sentences = [
        "This note records observations, definitions, and open questions about the topic.",
        "Key ideas connect evidence from several sources and suggest directions for further study.",
        "Practitioners compare models carefully and note where assumptions begin to break down.",
        "Short summaries make it easier to revisit the material and spot related notes later.",
        "Examples from everyday settings keep the discussion concrete and testable.",
    ]
    tags = [f"@{WORDS[(index + k) % len(WORDS)]}" for k in range(2)]
    lines.append(f"A study note about {title}, filed for quick reference and later synthesis.")
    lines.append("")
    while sum(len(x) + 1 for x in lines) < target_bytes:
        lines.append(" ".join(rng.choice(sentences) for _ in range(2)))
        lines.append("")
    lines.append(f"Related: [[{make_title((index + 17) % 100000)}]]")
    lines.append("")
    lines.append(" ".join(tags))
    lines.append("")
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# generate
# ---------------------------------------------------------------------------

def cmd_generate(args) -> dict:
    root = Path(args.out)
    root.mkdir(parents=True, exist_ok=True)
    folders = args.folders
    notes = args.notes
    t0 = time.perf_counter()
    written = 0
    bytes_total = 0
    for i in range(notes):
        folder = root / f"Group {i % folders:03d}" / f"{WORDS[(i // folders) % len(WORDS)].title()}"
        folder.mkdir(parents=True, exist_ok=True)
        title = make_title(i)
        body = make_body(title, i, args.target_bytes)
        path = folder / f"{i:07d} - {title}.md"
        data = body.encode("utf-8")
        with open(path, "xb") as f:
            f.write(data)
        written += 1
        bytes_total += len(data)
    elapsed = time.perf_counter() - t0
    return {
        "command": "generate",
        "out": str(root),
        "notes": written,
        "bytes": bytes_total,
        "elapsed_s": round(elapsed, 3),
        "notes_per_s": round(written / elapsed, 1) if elapsed else None,
    }


# ---------------------------------------------------------------------------
# scan
# ---------------------------------------------------------------------------

def cmd_scan(args) -> dict:
    root = Path(args.vault)
    t0 = time.perf_counter()
    count = 0
    dirs = 0
    total_bytes = 0
    for dirpath, _dirnames, filenames in os.walk(root):
        dirs += 1
        for name in filenames:
            if not (name.endswith(".md") or name.endswith(".markdown")):
                continue
            full = os.path.join(dirpath, name)
            try:
                st = os.stat(full)
            except OSError:
                continue
            count += 1
            total_bytes += st.st_size
            _ = (st.st_mtime_ns, st.st_size)
    elapsed = time.perf_counter() - t0
    return {
        "command": "scan",
        "vault": str(root),
        "notes": count,
        "dirs": dirs,
        "bytes": total_bytes,
        "elapsed_s": round(elapsed, 3),
        "notes_per_s": round(count / elapsed, 1) if elapsed else None,
    }


# ---------------------------------------------------------------------------
# sqlite-probe
# ---------------------------------------------------------------------------

CATALOG_SCHEMA = """
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
CREATE TABLE notes(
  id TEXT PRIMARY KEY,
  vault_id TEXT NOT NULL,
  path TEXT NOT NULL UNIQUE,
  title TEXT NOT NULL,
  hash TEXT NOT NULL,
  deleted INTEGER NOT NULL DEFAULT 0,
  mtime_ns INTEGER NOT NULL DEFAULT 0,
  size_bytes INTEGER NOT NULL DEFAULT 0,
  folder TEXT NOT NULL,
  updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX notes_by_title ON notes(vault_id, deleted, title COLLATE NOCASE, id);
CREATE INDEX notes_by_folder ON notes(vault_id, deleted, folder, title COLLATE NOCASE, id);
CREATE TABLE blocks(
  id TEXT PRIMARY KEY,
  note_id TEXT NOT NULL,
  text TEXT NOT NULL,
  ordinal INTEGER NOT NULL,
  deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX blocks_by_note ON blocks(note_id, deleted, ordinal);
CREATE VIRTUAL TABLE notes_fts USING fts5(block_id UNINDEXED, note_id UNINDEXED, title, text, tokenize='unicode61');
CREATE TABLE tags(note_id TEXT NOT NULL, tag TEXT NOT NULL, PRIMARY KEY(note_id, tag));
CREATE INDEX tags_by_tag ON tags(tag, note_id);
CREATE TABLE edges(source TEXT NOT NULL, target TEXT NOT NULL, PRIMARY KEY(source, target));
CREATE INDEX edges_target ON edges(target);
CREATE TABLE index_state(vault_id TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(vault_id, key));
"""


def _query_stats(conn: sqlite3.Connection, queries: list[tuple[str, tuple]], repeat: int = 5):
    timings: dict[str, list[float]] = {}
    for label, sql, params in queries:
        samples = []
        for _ in range(repeat):
            t0 = time.perf_counter()
            rows = conn.execute(sql, params).fetchall()
            samples.append((time.perf_counter() - t0) * 1000.0)
            assert rows is not None
        timings.setdefault(label, []).extend(samples)
    return {
        label: {
            "p50_ms": round(statistics.median(samples), 2),
            "p95_ms": round(percentile(samples, 95), 2),
            "max_ms": round(max(samples), 2),
        }
        for label, samples in timings.items()
    }


def cmd_sqlite_probe(args) -> dict:
    db_path = Path(args.db)
    if db_path.exists():
        db_path.unlink()
    for suffix in ("-wal", "-shm"):
        side = Path(str(db_path) + suffix)
        if side.exists():
            side.unlink()
    db_path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(str(db_path))
    conn.executescript(CATALOG_SCHEMA)

    notes = args.notes
    blocks_per = args.blocks_per_note
    folders = args.folders
    batch = max(100, args.batch)

    t_seed = time.perf_counter()
    note_rows = []
    block_rows = []
    tag_rows = []
    edge_rows = []

    def flush():
        if not note_rows:
            return
        conn.executemany(
            "INSERT INTO notes(id,vault_id,path,title,hash,deleted,mtime_ns,size_bytes,folder,updated_at) VALUES (?,?,?,?,?,0,?,?,?,?)",
            note_rows,
        )
        conn.executemany(
            "INSERT INTO blocks(id,note_id,text,ordinal) VALUES (?,?,?,?)",
            block_rows,
        )
        conn.executemany(
            "INSERT INTO notes_fts(block_id,note_id,title,text) VALUES (?,?,?,?)",
            [
                (b[0], b[1], note_rows_title[b[1]], b[2])
                for b in block_rows
            ],
        )
        conn.executemany("INSERT INTO tags(note_id,tag) VALUES (?,?)", tag_rows)
        conn.executemany("INSERT INTO edges(source,target) VALUES (?,?)", edge_rows)
        conn.commit()
        note_rows.clear()
        block_rows.clear()
        tag_rows.clear()
        edge_rows.clear()
        note_rows_title.clear()

    note_rows_title: dict[str, str] = {}
    for i in range(notes):
        note_id = f"n{i:08d}"
        title = make_title(i)
        folder = f"Group {i % folders:03d}"
        path = f"/vault/{folder}/{i:07d} - {title}.md"
        note_rows.append(
            (note_id, "v", path, title, f"h{i:016x}", 1_700_000_000_000_000_000 + i, 1200, folder, 1_700_000_000 + i)
        )
        note_rows_title[note_id] = title
        for b in range(blocks_per):
            bid = f"{note_id}b{b}"
            text = (
                f"{title} section {b}. "
                + " ".join(WORDS[(i + b * 3 + k * 5) % len(WORDS)] for k in range(18))
                + f" observation {i} {b}."
            )
            block_rows.append((bid, note_id, text, b))
        tag_rows.append((note_id, f"@{WORDS[i % len(WORDS)]}"))
        edge_rows.append((note_id, f"n{(i + 17) % notes:08d}"))
        if len(note_rows) >= batch:
            flush()
    flush()
    seed_elapsed = time.perf_counter() - t_seed

    # Realistic query mix: single-term (common), two-term (rarer), title prefix.
    probe_terms = [WORDS[(i * 9) % len(WORDS)] for i in range(args.queries)]
    queries: list[tuple[str, str, tuple]] = []
    for idx, term in enumerate(probe_terms):
        other = WORDS[(idx * 5 + 2) % len(WORDS)]
        queries.append((f"fts_single_{idx % 5}", "SELECT count(*) FROM notes_fts WHERE notes_fts MATCH ?", (term,)))
        queries.append((f"fts_multi_{idx % 5}", "SELECT count(*) FROM notes_fts WHERE notes_fts MATCH ?", (f"{term} {other}",)))
        queries.append((
            f"fts_topk_{idx % 5}",
            "SELECT note_id, bm25(notes_fts, 0, 0, 3, 1) AS rank FROM notes_fts"
            " WHERE notes_fts MATCH ? ORDER BY rank LIMIT 20",
            (term,),
        ))
        queries.append((
            f"title_prefix_{idx % 5}",
            "SELECT id,title FROM notes WHERE vault_id=? AND deleted=0 AND title >= ?"
            " ORDER BY title COLLATE NOCASE, id LIMIT 100",
            ("v", f"{term.title()}"),
        ))
    queries.append(("list_page", "SELECT id,path,title,updated_at FROM notes WHERE vault_id=? AND deleted=0 AND folder=? ORDER BY title COLLATE NOCASE, id LIMIT 100", ("v", "Group 001")))
    queries.append(("list_page_deep", "SELECT id,path,title,updated_at FROM notes WHERE vault_id=? AND deleted=0 AND title >= ? ORDER BY title COLLATE NOCASE, id LIMIT 100", ("v", "M")))
    queries.append(("tag_page", "SELECT n.id,n.title FROM tags t JOIN notes n ON n.id=t.note_id WHERE t.tag=? ORDER BY n.title COLLATE NOCASE, n.id LIMIT 100", (f"@{WORDS[3]}",)))
    queries.append(("count_all", "SELECT count(*) FROM notes WHERE vault_id=? AND deleted=0", ("v",)))
    timings = _query_stats(conn, queries, repeat=3)

    # Vacuum-free size accounting (WAL included if present).
    conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    size_main = db_path.stat().st_size if db_path.exists() else 0
    wal = Path(str(db_path) + "-wal")
    size_wal = wal.stat().st_size if wal.exists() else 0
    result = {
        "command": "sqlite-probe",
        "db": str(db_path),
        "notes": notes,
        "blocks": notes * blocks_per,
        "notes_per_block": blocks_per,
        "seed_elapsed_s": round(seed_elapsed, 2),
        "notes_per_s": round(notes / seed_elapsed, 1) if seed_elapsed else None,
        "db_bytes": size_main,
        "db_human": human_bytes(size_main),
        "wal_bytes": size_wal,
        "timings": {k: v for k, v in sorted(timings.items())},
    }
    conn.close()
    # Optional cleanup of large probe DBs unless kept.
    if args.cleanup:
        for suffix in ("", "-wal", "-shm"):
            p = Path(str(db_path) + suffix)
            if p.exists():
                p.unlink()
    return result


def main():
    parser = argparse.ArgumentParser(description="Prism vault scale benchmark harness")
    sub = parser.add_subparsers(dest="command", required=True)

    p_gen = sub.add_parser("generate")
    p_gen.add_argument("--out", required=True)
    p_gen.add_argument("--notes", type=int, default=100_000)
    p_gen.add_argument("--folders", type=int, default=100)
    p_gen.add_argument("--target-bytes", type=int, default=900)

    p_scan = sub.add_parser("scan")
    p_scan.add_argument("--vault", required=True)

    p_probe = sub.add_parser("sqlite-probe")
    p_probe.add_argument("--db", required=True)
    p_probe.add_argument("--notes", type=int, default=100_000)
    p_probe.add_argument("--blocks-per-note", type=int, default=2)
    p_probe.add_argument("--folders", type=int, default=20)
    p_probe.add_argument("--queries", type=int, default=15)
    p_probe.add_argument("--batch", type=int, default=2000)
    p_probe.add_argument("--cleanup", action="store_true")

    p_all = sub.add_parser("all")
    p_all.add_argument("--work", default="/tmp/prism-bench")
    p_all.add_argument("--notes", type=int, default=100_000)

    args = parser.parse_args()
    if args.command == "generate":
        out = cmd_generate(args)
    elif args.command == "scan":
        out = cmd_scan(args)
    elif args.command == "sqlite-probe":
        out = cmd_sqlite_probe(args)
    elif args.command == "all":
        work = Path(args.work)
        vault = work / "vault"
        db = work / "catalog.db"
        gen_args = argparse.Namespace(out=str(vault), notes=args.notes, folders=100, target_bytes=900)
        gen = cmd_generate(gen_args)
        scan = cmd_scan(argparse.Namespace(vault=str(vault)))
        probe = cmd_sqlite_probe(argparse.Namespace(
            db=str(db), notes=args.notes, blocks_per_note=2, folders=20,
            queries=15, batch=2000, cleanup=False,
        ))
        out = {"generate": gen, "scan": scan, "sqlite_probe": probe}
    else:
        parser.error(f"unknown command {args.command}")
        return
    print(json.dumps(out, indent=2))


if __name__ == "__main__":
    main()
