//! Saved provider accounts, in the main server's table and shape.
use super::{
    Store,
    conversation::{id, now},
};
use rusqlite::{Connection, OptionalExtension, Result, Row, params};
use serde_json::Value;

#[derive(Clone)]
pub struct Credential {
    pub id: String,
    pub integration: String,
    pub label: String,
    pub value: Value,
}

pub struct Added {
    pub credential: Credential,
    pub activated: bool,
}

pub struct Removed {
    pub integration: String,
    /// Set when the removed account was in use, with the account that takes over, if any.
    pub switched: Option<Option<String>>,
}

const COLUMNS: &str = "id,integration_id,label,value";
/// Accounts from before the active flag count as used from the newest.
const NEWEST: &str = "ORDER BY active DESC,time_created DESC,id DESC LIMIT 1";

fn decode(row: &Row) -> Result<Credential> {
    let value: String = row.get(3)?;
    Ok(Credential {
        id: row.get(0)?,
        integration: row.get(1)?,
        label: row.get(2)?,
        value: serde_json::from_str(&value).map_err(|_| rusqlite::Error::InvalidQuery)?,
    })
}

fn find(db: &Connection, key: &str) -> Result<Option<Credential>> {
    db.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM credential WHERE id=? AND integration_id IS NOT NULL"
    ))?
    .query_row([key], decode)
    .optional()
}

fn active(db: &Connection, integration: &str) -> Result<Option<String>> {
    db.prepare_cached(&format!(
        "SELECT id FROM credential WHERE integration_id=? {NEWEST}"
    ))?
    .query_row([integration], |row| row.get(0))
    .optional()
}

fn select(db: &Connection, integration: &str, key: &str) -> Result<()> {
    db.execute(
        "UPDATE credential SET active=(id=?1) WHERE integration_id=?2",
        [key, integration],
    )?;
    Ok(())
}

fn store(db: &Connection, key: &str, value: &Value) -> Result<()> {
    db.execute(
        "UPDATE credential SET value=?1,time_updated=?2 WHERE id=?3",
        params![value.to_string(), now(), key],
    )?;
    Ok(())
}

impl Store {
    /// Every account, the one in use last within its integration.
    pub fn credentials(&self) -> Result<Vec<Credential>> {
        self.0
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM credential WHERE integration_id IS NOT NULL ORDER BY active,time_created,id"
            ))?
            .query_map([], decode)?
            .collect()
    }

    pub fn credential(&self, key: &str) -> Result<Option<Credential>> {
        find(&self.0, key)
    }

    /// The new account becomes the one in use, unless `activate` is false and there already is one.
    pub fn add_credential(
        &mut self,
        key: Option<String>,
        integration: &str,
        label: &str,
        value: Value,
        activate: bool,
    ) -> Result<Added> {
        let key = key.map_or_else(|| id("cred"), Ok)?;
        let tx = self.0.transaction()?;
        let current = active(&tx, integration)?;
        let activated = activate || current.is_none();
        tx.execute(
            "INSERT INTO credential(id,integration_id,label,value,active,time_created,time_updated) VALUES(?1,?2,?3,?4,0,?5,?5)",
            params![key, integration, label, value.to_string(), now()],
        )?;
        let chosen = if activated {
            Some(&key)
        } else {
            current.as_ref()
        };
        if let Some(chosen) = chosen {
            select(&tx, integration, chosen)?;
        }
        tx.commit()?;
        Ok(Added {
            credential: Credential {
                id: key,
                integration: integration.into(),
                label: label.into(),
                value,
            },
            activated,
        })
    }

    /// The integration, when the name changed.
    pub fn label_credential(&mut self, key: &str, label: &str) -> Result<Option<String>> {
        self.0
            .query_row(
                "UPDATE credential SET label=?1,time_updated=?2 WHERE id=?3 AND label<>?1 AND integration_id IS NOT NULL RETURNING integration_id",
                params![label, now(), key],
                |row| row.get(0),
            )
            .optional()
    }

    /// The integration, when the account in use changed.
    pub fn activate_credential(&mut self, key: &str) -> Result<Option<String>> {
        let tx = self.0.transaction()?;
        let Some(found) = find(&tx, key)? else {
            return Ok(None);
        };
        let changed = active(&tx, &found.integration)?.as_deref() != Some(key);
        select(&tx, &found.integration, key)?;
        tx.commit()?;
        Ok(changed.then_some(found.integration))
    }

    /// Saves renewed tokens unless the account changed since `before` was read. Returns what is saved now.
    pub fn renew_credential(
        &mut self,
        key: &str,
        before: &Value,
        after: &Value,
    ) -> Result<Option<Value>> {
        let tx = self.0.transaction()?;
        let Some(current) = find(&tx, key)? else {
            return Ok(None);
        };
        if current.value != *before {
            return Ok(Some(current.value));
        }
        store(&tx, key, after)?;
        tx.commit()?;
        Ok(Some(after.clone()))
    }

    pub fn remove_credential(&mut self, key: &str) -> Result<Option<Removed>> {
        let tx = self.0.transaction()?;
        let Some(found) = find(&tx, key)? else {
            return Ok(None);
        };
        let used = active(&tx, &found.integration)?.as_deref() == Some(key);
        tx.execute("DELETE FROM credential WHERE id=?", [key])?;
        let switched = if used {
            let next = active(&tx, &found.integration)?;
            if let Some(next) = &next {
                select(&tx, &found.integration, next)?;
            }
            Some(next)
        } else {
            None
        };
        tx.commit()?;
        Ok(Some(Removed {
            integration: found.integration,
            switched,
        }))
    }

    /// A value kept for the service itself, created on first use.
    pub fn native_setting(&mut self, key: &str, initial: &str) -> Result<String> {
        self.0.execute(
            "INSERT INTO kv(key,value,time_created,time_updated) VALUES(?1,?2,?3,?3) ON CONFLICT(key) DO NOTHING",
            params![key, initial, now()],
        )?;
        self.0
            .query_row("SELECT value FROM kv WHERE key=?", [key], |row| row.get(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn one_account_is_used_at_a_time_and_renewals_never_overwrite_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let mut db = Store::interactive(&dir.join("interactive.sqlite"), &dir, &dir).unwrap();
        let mut add = |label: &str, activate| {
            let value = json!({"type":"key","key":label});
            let added = db.add_credential(None, "openai", label, value, activate);
            let added = added.unwrap();
            (added.credential.id, added.activated)
        };
        let (first, used) = add("one", false);
        assert!(used, "the only account is used");
        let (second, used) = add("two", false);
        assert!(!used);
        let (third, used) = add("three", true);
        assert!(used);
        let last = |db: &Store| db.credentials().unwrap().pop().unwrap().id;
        assert_eq!(last(&db), third);
        assert_eq!(db.activate_credential(&third).unwrap(), None);
        assert_eq!(
            db.activate_credential(&first).unwrap().as_deref(),
            Some("openai")
        );
        assert_eq!(last(&db), first);
        assert_eq!(db.label_credential(&first, "one").unwrap(), None);
        assert!(db.label_credential(&first, "uno").unwrap().is_some());

        let removed = db.remove_credential(&second).unwrap().unwrap();
        assert!(removed.switched.is_none());
        let removed = db.remove_credential(&first).unwrap().unwrap();
        assert_eq!(removed.switched, Some(Some(third.clone())));

        let old = json!({"type":"key","key":"three"});
        let new = json!({"type":"key","key":"new"});
        let late = json!({"type":"key","key":"late"});
        assert_eq!(
            db.renew_credential(&third, &old, &new).unwrap().as_ref(),
            Some(&new)
        );
        assert_eq!(
            db.renew_credential(&third, &old, &late).unwrap().as_ref(),
            Some(&new)
        );
        let removed = db.remove_credential(&third).unwrap().unwrap();
        assert_eq!(removed.switched, Some(None));
        assert!(db.remove_credential(&third).unwrap().is_none());
    }
}
