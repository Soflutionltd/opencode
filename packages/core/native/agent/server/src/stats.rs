//! What the conversations of a time range amount to: activity, tokens, cost and tools.
use super::{Store, usage::Usage};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use rusqlite::{Result, named_params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, PartialEq)]
pub enum Detail {
    None,
    Summary,
    Tools,
}

pub struct Asked {
    /// Milliseconds. From the first message when not given.
    pub from: Option<i64>,
    pub to: i64,
    pub project: Option<String>,
    /// Where a day begins.
    pub zone: TimeZone,
    pub detail: Detail,
}

/// A copy of a conversation does not count what it was copied with.
const RANGE: &str = "message.time_created>=:from AND message.time_created<:to AND (session.fork_session_id IS NULL OR message.time_created>=session.time_created) AND (:project IS NULL OR session.project_id=:project)";

#[derive(Default)]
struct Count {
    calls: u64,
    succeeded: u64,
    failed: u64,
    unfinished: u64,
    lasted: Vec<i64>,
}

impl Count {
    fn add(&mut self, status: Option<&str>, lasted: Option<i64>) {
        self.calls += 1;
        match status {
            Some("completed") => self.succeeded += 1,
            Some("error") => self.failed += 1,
            _ => self.unfinished += 1,
        }
        self.lasted.extend(lasted);
    }

    fn told(&self) -> Value {
        json!({"calls":self.calls,"succeeded":self.succeeded,"failed":self.failed,"unfinished":self.unfinished})
    }

    /// The middle of how long the calls lasted.
    fn middle(&mut self) -> Option<f64> {
        self.lasted.sort_unstable();
        let half = self.lasted.len() / 2;
        let upper = *self.lasted.get(half)?;
        let lower = match self.lasted.len().is_multiple_of(2) {
            true => self.lasted[half - 1],
            false => upper,
        };
        Some((lower + upper) as f64 / 2.0)
    }
}

fn total(usage: &Usage) -> u64 {
    usage.input + usage.output + usage.reasoning + usage.read + usage.write
}

/// The most days in a row.
fn streak(days: &BTreeMap<Date, u64>) -> u64 {
    let (mut longest, mut current, mut before) = (0, 0, None::<Date>);
    for day in days.keys() {
        let follows = before.and_then(|before| before.tomorrow().ok()) == Some(*day);
        current = if follows { current + 1 } else { 1 };
        longest = longest.max(current);
        before = Some(*day);
    }
    longest
}

impl Store {
    pub fn stats(&self, asked: &Asked) -> Result<Value> {
        let Asked { to, project, .. } = asked;
        let from = match asked.from {
            Some(from) => from,
            None => {
                let first = format!(
                    "SELECT min(message.time_created) FROM session_message message JOIN session_v2 session ON session.id=message.session_id WHERE message.type IN ('user','assistant') AND {RANGE}"
                );
                let first = self.0.query_row(
                    &first,
                    named_params! {":from":0,":to":to,":project":project},
                    |row| row.get::<_, Option<i64>>(0),
                )?;
                first.unwrap_or(*to)
            }
        };
        let range = named_params! {":from":from,":to":to,":project":project};

        let (mut sessions, mut subagents) = (BTreeSet::new(), BTreeSet::new());
        let (mut prompts, mut steps, mut spent) = (0_u64, 0_u64, Usage::default());
        let mut days = BTreeMap::<Date, u64>::new();
        let mut models = HashMap::<String, (Value, u64, Usage)>::new();
        let every = format!(
            "SELECT message.session_id,session.parent_id,message.type,message.time_created,json_extract(message.data,'$.model.providerID'),json_extract(message.data,'$.model.id'),json_extract(message.data,'$.model.variant'),json_extract(message.data,'$.cost'),json_extract(message.data,'$.tokens.input'),json_extract(message.data,'$.tokens.output'),json_extract(message.data,'$.tokens.reasoning'),json_extract(message.data,'$.tokens.cache.read'),json_extract(message.data,'$.tokens.cache.write') FROM session_message message JOIN session_v2 session ON session.id=message.session_id WHERE message.type IN ('user','assistant') AND {RANGE}"
        );
        let mut every = self.0.prepare_cached(&every)?;
        let mut rows = every.query(range)?;
        while let Some(row) = rows.next()? {
            let sid = row.get::<_, String>(0)?;
            let main = row.get::<_, Option<String>>(1)?.is_none();
            match main {
                true => sessions.insert(sid),
                false => subagents.insert(sid),
            };
            if row.get_ref(2)?.as_str()? == "user" {
                prompts += u64::from(main);
                continue;
            }
            // Older ones can be negative.
            let count = |at| -> Result<u64> {
                let own = row.get::<_, Option<f64>>(at)?;
                Ok(own.unwrap_or_default().max(0.0) as u64)
            };
            let usage = Usage {
                cost: row.get::<_, Option<f64>>(7)?.unwrap_or_default(),
                input: count(8)?,
                output: count(9)?,
                reasoning: count(10)?,
                read: count(11)?,
                write: count(12)?,
            };
            steps += 1;
            spent.add(&usage);
            if let Ok(at) = Timestamp::from_millisecond(row.get(3)?) {
                let day = asked.zone.to_datetime(at).date();
                *days.entry(day).or_default() += 1;
            }
            let provider = row.get::<_, Option<String>>(4)?;
            let model = row.get::<_, Option<String>>(5)?;
            let (Some(provider), Some(model)) = (provider, model) else {
                continue;
            };
            let variant = row.get::<_, Option<String>>(6)?;
            let variant = variant.filter(|own| !own.is_empty());
            let mut named = json!({"providerID":provider,"id":model});
            if let Some(variant) = variant {
                named["variant"] = json!(variant);
            }
            let own = models.entry(named.to_string());
            let own = own.or_insert_with(|| (named, 0, Usage::default()));
            own.1 += 1;
            own.2.add(&usage);
        }

        let tools = match asked.detail {
            Detail::None => json!({"mode":"none"}),
            detail => {
                let (mut all, mut each) = (Count::default(), BTreeMap::<String, Count>::new());
                // The parts are stored beside their message, or in it.
                let calls = |from: &str, part: &str| {
                    format!(
                        "SELECT json_extract({part},'$.name'),json_extract({part},'$.state.status'),json_extract({part},'$.time.completed')-coalesce(json_extract({part},'$.time.ran'),json_extract({part},'$.time.created')) FROM {from} WHERE message.type='assistant' AND json_extract({part},'$.type')='tool' AND {RANGE}"
                    )
                };
                let aside = calls(
                    "session_part part JOIN session_message message ON message.id=part.message_id JOIN session_v2 session ON session.id=message.session_id",
                    "part.data",
                );
                let within = calls(
                    "session_message message JOIN session_v2 session ON session.id=message.session_id,json_each(message.data,'$.content') content",
                    "content.value",
                );
                let mut found = self
                    .0
                    .prepare_cached(&format!("{aside} UNION ALL {within}"))?;
                let mut rows = found.query(range)?;
                while let Some(row) = rows.next()? {
                    let status = row.get::<_, Option<String>>(1)?;
                    all.add(status.as_deref(), None);
                    if let Some(name) = row.get::<_, Option<String>>(0)?
                        && detail == Detail::Tools
                    {
                        let lasted = row.get::<_, Option<f64>>(2)?;
                        let lasted = lasted.map(|lasted| lasted as i64);
                        each.entry(name).or_default().add(status.as_deref(), lasted);
                    }
                }
                let mut told = json!({"mode":"summary","totals":all.told()});
                if detail == Detail::Tools {
                    let mut each = each.into_iter().collect::<Vec<_>>();
                    each.sort_by_key(|(_, own)| std::cmp::Reverse(own.calls));
                    let each = each.into_iter().map(|(name, mut own)| {
                        let mut told = own.told();
                        told["name"] = json!(name);
                        if let Some(middle) = own.middle() {
                            told["durationP50"] = json!(middle);
                        }
                        told
                    });
                    told["mode"] = json!("detail");
                    told["usage"] = each.collect();
                }
                told
            }
        };

        // Summaries are not steps.
        let mut beside = self.0.prepare_cached("SELECT json_extract(event.data,'$.cost'),json_extract(event.data,'$.tokens') FROM event JOIN session_v2 session ON session.id=event.aggregate_id WHERE event.type LIKE 'session.usage.recorded%' AND json_extract(event.data,'$.source')='compaction' AND event.created>=:from AND event.created<:to AND (:project IS NULL OR session.project_id=:project)")?;
        let mut rows = beside.query(range)?;
        while let Some(row) = rows.next()? {
            let tokens = row.get::<_, Option<String>>(1)?;
            let tokens = tokens.and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let tokens = tokens.unwrap_or_default();
            let count = |at: &str| {
                let own = tokens.pointer(at).and_then(Value::as_u64);
                own.unwrap_or_default()
            };
            spent.add(&Usage {
                cost: row.get::<_, Option<f64>>(0)?.unwrap_or_default(),
                input: count("/input"),
                output: count("/output"),
                reasoning: count("/reasoning"),
                read: count("/cache/read"),
                write: count("/cache/write"),
            });
        }

        let mut models = models.into_values().collect::<Vec<_>>();
        models.sort_by_key(|(_, _, usage)| std::cmp::Reverse(total(usage)));
        let models = models.into_iter().map(|(model, steps, usage)| {
            json!({"model":model,"steps":steps,"tokens":usage.tokens(),"cost":usage.cost})
        });
        let activity = days.iter();
        let activity = activity.map(|(day, steps)| json!({"date":day.to_string(),"steps":steps}));
        Ok(json!({
            "range":{"from":from,"to":to},"sessions":sessions.len(),"subagents":subagents.len(),
            "prompts":prompts,"steps":steps,"tokens":spent.tokens(),"cost":spent.cost,"tools":tools,
            "activeDays":days.len(),"streak":streak(&days),"activity":activity.collect::<Vec<_>>(),
            "models":models.collect::<Vec<_>>()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_streak_is_broken_by_a_day_without_work() {
        let days = ["2026-02-27", "2026-02-28", "2026-03-01", "2026-03-03"];
        let days = days.map(|day| (day.parse::<Date>().unwrap(), 1));
        assert_eq!(streak(&days.into_iter().collect()), 3);
        assert_eq!(streak(&BTreeMap::new()), 0);
    }

    #[test]
    fn the_middle_of_an_even_count_is_between_two() {
        let mut count = Count::default();
        assert_eq!(count.middle(), None);
        for lasted in [9, 1, 4] {
            count.add(Some("completed"), Some(lasted));
        }
        assert_eq!(count.middle(), Some(4.0));
        count.add(None, Some(5));
        assert_eq!(count.middle(), Some(4.5));
        assert_eq!((count.succeeded, count.unfinished), (3, 1));
    }
}
