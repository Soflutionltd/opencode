//! Images and videos being made, so a service that starts again knows what it was asked for.
use super::{Store, conversation::now, kv};
use rusqlite::Result;

const PREFIX: &str = "arccode:making:";

impl Store {
    pub fn keep_work(&self, id: &str, about: &str) -> Result<()> {
        kv::set(&self.0, &format!("{PREFIX}{id}"), about, now()).map(|_| ())
    }

    pub fn drop_work(&self, id: &str) -> Result<()> {
        kv::remove(&self.0, &format!("{PREFIX}{id}")).map(|_| ())
    }

    /// The name of each and what was kept about it.
    pub fn works(&self) -> Result<Vec<(String, String)>> {
        self.0
            .prepare("SELECT substr(key,length(?1)+1),value FROM kv WHERE substr(key,1,length(?1))=?1 ORDER BY time_created,key")?
            .query_map([PREFIX], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }
}
