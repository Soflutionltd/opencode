//! Where the user chose to search the web, under the key of the main server.
use super::{Store, conversation::now, kv};
use rusqlite::{OptionalExtension, Result};

const KEY: &str = "websearch:provider";

impl Store {
    /// As JSON: a name, `"random"`, or `false` once it was turned off.
    pub fn search_choice(&self) -> Result<Option<String>> {
        self.0
            .prepare_cached("SELECT value FROM kv WHERE key=?1")?
            .query_row([KEY], |row| row.get(0))
            .optional()
    }

    pub fn choose_search(&self, choice: &str) -> Result<()> {
        kv::set(&self.0, KEY, choice, now()).map(|_| ())
    }
}
