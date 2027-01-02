use crate::encode;
use rusqlite::{Connection, Error, OptionalExtension, Result, Row, ToSql, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Previous,
    Next,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Order {
    Asc,
    Desc,
}

#[derive(Deserialize)]
pub struct Cursor {
    pub id: String,
    pub direction: Direction,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Selection {
    One {
        id: String,
    },
    Page {
        session: String,
        cursor: Option<Cursor>,
        order: Option<Order>,
        limit: Option<i64>,
        filter: Option<String>,
    },
    Latest {
        session: String,
        after: Option<i64>,
        before: Option<i64>,
    },
    Finals {
        session: String,
        after: Option<i64>,
    },
    /// From this one on.
    Since {
        session: String,
        from: i64,
    },
}

#[derive(Serialize)]
pub struct Message {
    pub id: String,
    pub session_id: String,
    pub r#type: String,
    seq: i64,
    pub time_created: i64,
    time_updated: i64,
    pub data: Box<RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stored_parts: Option<Vec<Box<RawValue>>>,
}

// Validate stored envelopes without materializing another tree of the complete
// message or changing the order of object keys. Hydration stays with the decoder.
fn decode(row: &Row<'_>) -> Result<Message> {
    let raw: String = row.get(6)?;
    Ok(Message {
        id: row.get(0)?,
        session_id: row.get(1)?,
        r#type: row.get(2)?,
        seq: row.get(3)?,
        time_created: row.get(4)?,
        time_updated: row.get(5)?,
        stored_parts: None,
        data: RawValue::from_string(raw).map_err(|_| Error::InvalidQuery)?,
    })
}

pub(super) fn select(db: &mut Connection, selection: Selection) -> Result<Vec<Message>> {
    let mut query = String::from(
        "SELECT id,session_id,type,seq,time_created,time_updated,data FROM session_message WHERE ",
    );
    let mut values: Vec<&dyn ToSql> = Vec::new();
    let mut reverse = false;
    match &selection {
        Selection::One { id } => {
            query.push_str("id=?");
            values.push(id);
        }
        Selection::Page {
            session,
            cursor,
            order,
            limit,
            filter,
        } => {
            reverse = cursor
                .as_ref()
                .is_some_and(|c| matches!(c.direction, Direction::Previous));
            let ascending = matches!(order, Some(Order::Asc)) != reverse;
            query.push_str("session_id=?");
            values.push(session);
            if let Some(cursor) = cursor {
                // A missing anchor or an ID from another session must produce an empty page.
                query.push_str(if ascending { " AND seq>" } else { " AND seq<" });
                query.push_str("(SELECT seq FROM session_message WHERE session_id=? AND id=?)");
                values.extend([session as &dyn ToSql, &cursor.id]);
            }
            if let Some(kind) = filter {
                query.push_str(" AND type=?");
                values.push(kind);
            }
            query.push_str(if ascending {
                " ORDER BY seq ASC"
            } else {
                " ORDER BY seq DESC"
            });
            if let Some(limit) = limit {
                query.push_str(" LIMIT ?");
                values.push(limit);
            }
        }
        Selection::Latest {
            session,
            after,
            before,
        } => {
            query.push_str("session_id=? AND type='assistant'");
            values.push(session);
            if let Some(lower) = after {
                query.push_str(" AND seq>?");
                values.push(lower);
            }
            if let Some(upper) = before {
                query.push_str(" AND seq<?");
                values.push(upper);
            }
            query.push_str(" ORDER BY seq DESC LIMIT 20");
        }
        Selection::Since { session, from } => {
            query.push_str("session_id=? AND seq>=? ORDER BY seq ASC");
            values.extend([session as &dyn ToSql, from]);
        }
        Selection::Finals { session, after } => {
            query.push_str("session_id=? AND type IN ('assistant','idle')");
            values.push(session);
            if let Some(lower) = after {
                query.push_str(" AND seq>?");
                values.push(lower);
            }
            query.push_str(" ORDER BY seq ASC");
        }
    }
    // A projector may split inline content into separate rows while a reader is
    // paging. Read the page and its parts from one snapshot to avoid duplicates.
    let snapshot = db.transaction()?;
    let mut rows = snapshot
        .prepare_cached(&query)?
        .query_map(params_from_iter(values), decode)?
        .collect::<Result<Vec<_>>>()?;
    let ids: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.r#type == "assistant")
        .map(|(index, row)| (index, &row.id, &row.session_id))
        .collect();
    if !ids.is_empty() {
        let selection = encode(&ids)?;
        for row in rows.iter_mut().filter(|row| row.r#type == "assistant") {
            row.stored_parts = Some(Vec::new());
        }
        let mut statement = snapshot.prepare_cached(
            "SELECT json_extract(m.value,'$[0]'), p.data
               FROM json_each(?1) m CROSS JOIN session_part p
              WHERE p.message_id=json_extract(m.value,'$[1]')
                AND p.session_id=json_extract(m.value,'$[2]')
              ORDER BY m.key, p.ordinal",
        )?;
        let mut parts = statement.query([selection])?;
        while let Some(part) = parts.next()? {
            let index = usize::try_from(part.get::<_, i64>(0)?).map_err(|_| Error::InvalidQuery)?;
            let target = rows
                .get_mut(index)
                .and_then(|row| row.stored_parts.as_mut())
                .ok_or(Error::InvalidQuery)?;
            target.push(RawValue::from_string(part.get(1)?).map_err(|_| Error::InvalidQuery)?);
        }
    }
    snapshot.commit()?;
    if reverse {
        rows.reverse();
    }
    Ok(rows)
}

pub fn last_model(db: &Connection, session: &str) -> Result<String> {
    let model=db.prepare_cached("SELECT CASE WHEN json_type(data,'$.model') IN ('object','text') THEN json_extract(data,'$.model') END FROM session_message
        WHERE session_id=?1 AND type='assistant' ORDER BY seq DESC LIMIT 1")?
        .query_row([session],|row|row.get::<_,Option<String>>(0)).optional()?.flatten();
    encode(&model)
}
