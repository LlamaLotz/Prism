pub mod auto_linker;
pub mod mentions;
pub mod writer;

pub use auto_linker::{LinkMention, NoteLinker, TextRange};

use crate::db::Database;
use std::io;

pub struct LinkerEngine {
    db: Database,
}

impl LinkerEngine {
    pub fn new(db_path: &str) -> Result<Self, String> {
        let db = Database::open(db_path).map_err(|e| e.to_string())?;
        Ok(LinkerEngine { db })
    }

    pub fn update_db_links(&mut self, source: &str, targets: &[String]) -> io::Result<()> {
        self.db
            .update_links(source, targets)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
    }

    pub fn get_note_title(&self, id: &str) -> Result<String, String> {
        self.db
            .get_note_title(id)?
            .ok_or_else(|| format!("Note not found: {}", id))
    }
}
