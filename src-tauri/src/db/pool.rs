//! Connections kept between the read commands a window calls again and again.
//! A new connection starts with nothing: no schema read, no prepared
//! statement, no page in its cache and none of the database mapped, which in a
//! large vault costs a search hundreds of milliseconds.
//!
//! A kept connection is between transactions, so it sees what others wrote and
//! does not hold back the log. It does hold the file open: all are closed when
//! the database or the vault changes, and after a while without use.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::Connection;

/// Connections kept at most.
const MAX_IDLE: usize = 2;
/// The page cache each may fill, in KiB. A search of a large vault reads more
/// than the few megabytes of a short-lived connection hold.
const CACHE_KIB: i64 = 64 * 1024;
/// A connection unused for this long is closed.
const IDLE_FOR: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Kept {
    path: PathBuf,
    /// Moves when what is kept is thrown away, so that a connection in use at
    /// that moment is closed when it comes back.
    generation: u64,
    idle: Vec<(Connection, Instant)>,
    /// A thread is closing the connections left unused.
    reaping: bool,
}

pub(crate) struct Pool {
    idle_for: Duration,
    kept: Mutex<Kept>,
}

/// A connection that goes back to its pool when dropped.
pub(crate) struct Pooled {
    conn: Option<Connection>,
    generation: u64,
    pool: &'static Pool,
}

impl std::ops::Deref for Pooled {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.conn.as_ref().expect("held until dropped")
    }
}

impl Drop for Pooled {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            if !std::thread::panicking() {
                self.pool.give_back(conn, self.generation);
            }
        }
    }
}

/// The pool of the app's database.
pub(crate) fn shared() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| Pool::new(IDLE_FOR))
}

impl Pool {
    fn new(idle_for: Duration) -> Self {
        Pool {
            idle_for,
            kept: Mutex::default(),
        }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Closes every connection not in use; those in use are closed when done.
    pub(crate) fn clear(&self) {
        let idle = {
            let mut kept = self.kept();
            kept.generation += 1;
            std::mem::take(&mut kept.idle)
        };
        drop(idle);
    }

    /// A connection to the database at `path`, kept from an earlier call or
    /// opened now.
    pub(crate) fn get(&'static self, path: &Path) -> Result<Pooled, String> {
        if self.kept().path != path || !path.exists() {
            self.clear();
            self.kept().path = path.to_path_buf();
        }
        let (conn, generation) = {
            let mut kept = self.kept();
            (kept.idle.pop(), kept.generation)
        };
        let conn = match conn {
            Some((conn, _)) => {
                super::refresh_connection(&conn)?;
                conn
            }
            None => {
                let conn = super::open_database(path, true)?;
                conn.execute_batch(&format!("PRAGMA cache_size=-{CACHE_KIB}"))
                    .map_err(|e| e.to_string())?;
                conn
            }
        };
        Ok(Pooled {
            conn: Some(conn),
            generation,
            pool: self,
        })
    }

    fn give_back(&'static self, conn: Connection, generation: u64) {
        // One left inside a transaction would read old data and hold the log.
        // The vault's own copy of the search index is not worth its memory.
        if !conn.is_autocommit()
            || conn
                .execute_batch("DROP TABLE IF EXISTS temp.scoped_fts")
                .is_err()
        {
            return;
        }
        let mut kept = self.kept();
        if kept.generation != generation || kept.idle.len() >= MAX_IDLE {
            drop(kept);
            return;
        }
        kept.idle.push((conn, Instant::now()));
        if !kept.reaping {
            kept.reaping = std::thread::Builder::new()
                .name("prism-idle-connections".into())
                .spawn(move || self.reap())
                .is_ok();
        }
    }

    fn reap(&self) {
        loop {
            std::thread::sleep(self.idle_for / 4);
            let mut kept = self.kept();
            kept.idle.retain(|(_, since)| since.elapsed() < self.idle_for);
            if kept.idle.is_empty() {
                kept.reaping = false;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pool.sqlite");
        drop(super::super::open_database(&path, true).unwrap());
        (dir, path)
    }

    fn pool(idle_for: Duration) -> &'static Pool {
        Box::leak(Box::new(Pool::new(idle_for)))
    }

    fn mark(conn: &Connection) {
        conn.execute_batch("CREATE TEMP TABLE mark(x)").unwrap();
    }

    fn marked(conn: &Connection) -> bool {
        conn.prepare("SELECT x FROM temp.mark").is_ok()
    }

    fn count(conn: &Connection) -> i64 {
        conn.prepare_cached("SELECT count(*) FROM notes")
            .unwrap()
            .query_row([], |r| r.get(0))
            .unwrap()
    }

    fn add_note(conn: &Connection, id: &str) {
        conn.execute("INSERT INTO notes(id,path,title) VALUES(?1,?1,?1)", [id])
            .unwrap();
    }

    #[test]
    fn a_connection_is_used_again_and_sees_what_others_wrote() {
        let (_dir, path) = database();
        let pool = pool(IDLE_FOR);
        let first = pool.get(&path).unwrap();
        mark(&first);
        assert_eq!(count(&first), 0);
        let cache = |conn: &Connection| -> i64 {
            conn.query_row("PRAGMA cache_size", [], |r| r.get(0)).unwrap()
        };
        assert_eq!(cache(&first), -CACHE_KIB);
        drop(first);
        let other = Connection::open(&path).unwrap();
        add_note(&other, "a");
        let again = pool.get(&path).unwrap();
        assert!(marked(&again), "a new connection was opened");
        assert_eq!(count(&again), 1);
        assert_eq!(cache(&again), -CACHE_KIB);
    }

    #[test]
    fn a_kept_connection_does_not_hold_back_the_log() {
        let (_dir, path) = database();
        let pool = pool(IDLE_FOR);
        assert_eq!(count(&pool.get(&path).unwrap()), 0);
        let other = Connection::open(&path).unwrap();
        add_note(&other, "a");
        let busy: i64 = other
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
            .unwrap();
        assert_eq!(busy, 0);
    }

    #[test]
    fn one_left_inside_a_transaction_is_not_kept() {
        let (_dir, path) = database();
        let pool = pool(IDLE_FOR);
        let first = pool.get(&path).unwrap();
        mark(&first);
        first.execute_batch("BEGIN").unwrap();
        drop(first);
        assert!(!marked(&pool.get(&path).unwrap()));
    }

    #[test]
    fn only_a_few_are_kept() {
        let (_dir, path) = database();
        let pool = pool(IDLE_FOR);
        let many: Vec<_> = (0..MAX_IDLE + 3).map(|_| pool.get(&path).unwrap()).collect();
        drop(many);
        assert_eq!(pool.kept().idle.len(), MAX_IDLE);
    }

    #[test]
    fn once_cleared_the_file_can_be_removed() {
        let (_dir, path) = database();
        let pool = pool(IDLE_FOR);
        let in_use = pool.get(&path).unwrap();
        drop(pool.get(&path).unwrap());
        pool.clear();
        assert!(pool.kept().idle.is_empty());
        // One in use at the time is closed when it comes back.
        drop(in_use);
        assert!(pool.kept().idle.is_empty());
        std::fs::remove_file(&path).unwrap();
        // And a database made anew there gets its schema.
        assert_eq!(count(&pool.get(&path).unwrap()), 0);
    }

    #[test]
    fn another_database_closes_what_was_kept() {
        let (_first_dir, first) = database();
        let (_second_dir, second) = database();
        let pool = pool(IDLE_FOR);
        drop(pool.get(&first).unwrap());
        drop(pool.get(&second).unwrap());
        assert_eq!(pool.kept().idle.len(), 1);
        std::fs::remove_file(&first).unwrap();
    }

    #[test]
    fn unused_connections_are_closed() {
        let (_dir, path) = database();
        let pool = pool(Duration::from_millis(40));
        drop(pool.get(&path).unwrap());
        let started = Instant::now();
        while !pool.kept().idle.is_empty() {
            assert!(started.elapsed().as_secs() < 30, "still open");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
