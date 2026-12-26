//! What the user chose to always allow, in the main server's table and shape.
use super::{
    Store,
    conversation::{id, now},
};
use rusqlite::{ErrorCode, OptionalExtension, Result, Row, params};
use serde_json::{Value, json};

pub enum Edit {
    Saved(Value),
    Missing,
    /// The project already allows this.
    Taken {
        action: String,
        resource: String,
    },
}

const COLUMNS: &str = "id,project_id,action,resource,time_created,time_updated";

fn decode(row: &Row) -> Result<Value> {
    Ok(
        json!({"id":row.get::<_, String>(0)?,"projectID":row.get::<_, String>(1)?,
        "action":row.get::<_, String>(2)?,"resource":row.get::<_, String>(3)?,
        "time":{"created":row.get::<_, i64>(4)?,"updated":row.get::<_, i64>(5)?}}),
    )
}

impl Store {
    pub fn saved_permissions(&self, project: &str) -> Result<Vec<Value>> {
        self.0
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM permission WHERE project_id=? ORDER BY time_created,id"
            ))?
            .query_map([project], decode)?
            .collect()
    }

    pub fn save_permissions(
        &mut self,
        project: &str,
        action: &str,
        resources: &[String],
    ) -> Result<()> {
        let tx = self.0.transaction()?;
        for resource in resources {
            tx.execute(
                "INSERT INTO permission(id,project_id,action,resource,time_created,time_updated) VALUES(?1,?2,?3,?4,?5,?5) ON CONFLICT(project_id,action,resource) DO NOTHING",
                params![id("psv")?, project, action, resource, now()],
            )?;
        }
        tx.commit()
    }

    pub fn edit_permission(
        &mut self,
        key: &str,
        action: Option<String>,
        resource: Option<String>,
    ) -> Result<Edit> {
        let found = self
            .0
            .prepare_cached("SELECT action,resource FROM permission WHERE id=?")?
            .query_row([key], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((was, on)) = found else {
            return Ok(Edit::Missing);
        };
        let (action, resource) = (action.unwrap_or(was), resource.unwrap_or(on));
        let edited = self.0.query_row(
            &format!("UPDATE permission SET action=?1,resource=?2,time_updated=?3 WHERE id=?4 RETURNING {COLUMNS}"),
            params![action, resource, now(), key],
            decode,
        );
        match edited {
            Err(error) if error.sqlite_error_code() == Some(ErrorCode::ConstraintViolation) => {
                Ok(Edit::Taken { action, resource })
            }
            edited => edited.map(Edit::Saved),
        }
    }

    pub fn remove_permission(&mut self, key: &str) -> Result<()> {
        self.0.execute("DELETE FROM permission WHERE id=?", [key])?;
        Ok(())
    }
}
