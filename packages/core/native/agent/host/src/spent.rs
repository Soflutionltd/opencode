//! Where the tokens go: by day, model, project and conversation, counted from the conversations of
//! this computer when it is looked at. Subscriptions have no price for each token, so the value is
//! what the same calls cost with a key, at the public prices.
use super::{Failure, Reply, Shared, claude, generate::Endpoint, invalid, nearby, unavailable};
use arccode_server::{places::PASSING, spent::Spent, usage::Usage};
use axum::{
    Json,
    extract::{Query, State},
};
use jiff::{Timestamp, ToSpan, Unit, ZonedDateTime, tz::TimeZone};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

const LONGEST: i64 = 182;
/// Conversations told, the greediest first.
const SHOWN: usize = 50;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    /// One is the last 24 hours, by hour.
    days: i64,
    project: Option<String>,
}

/// A model as it is shown, and its public entry when it has prices.
struct Known {
    maker: String,
    name: String,
    priced: Option<Arc<Endpoint>>,
}

fn known(host: &Shared, provider: &str, model: &str) -> Known {
    let catalog = host.models.catalog.current();
    if let Some(name) = nearby::named(provider) {
        return Known {
            maker: name.to_owned(),
            name: model.to_owned(),
            priced: None,
        };
    }
    let (public, id) = super::statistics::public(host, provider, model);
    let mut models = catalog.models.iter();
    let priced = models.find(|own| own.provider == public && own.id == id);
    let own = host
        .models
        .claude
        .as_ref()
        .filter(|_| provider == claude::ID);
    let own = own.and_then(|own| own.models().into_iter().find(|own| own.id == model));
    let named = own.as_ref().or(priced);
    let named = named.and_then(|own| own.catalog.as_ref()?.title());
    let name = named.unwrap_or(model);
    Known {
        maker: host.integration_name(provider),
        name: name.trim_start_matches("Claude ").to_owned(),
        priced: priced.cloned(),
    }
}

#[derive(Default, Clone, Copy)]
struct Sum {
    usage: Usage,
    replies: u64,
    /// In dollars. What it would be without a cache is beside.
    value: f64,
    plain: f64,
    /// Tokens of models without a public price.
    unknown: u64,
}

fn all(usage: &Usage) -> u64 {
    usage.input + usage.output + usage.reasoning + usage.read + usage.write
}

impl Sum {
    fn add(&mut self, own: &Spent, known: &Known) {
        self.usage.add(&own.usage);
        self.replies += u64::from(own.last);
        let price = |usage: Usage| match &known.priced {
            Some(endpoint) => super::usage::counted(endpoint, usage).cost,
            None => 0.0,
        };
        let value = price(own.usage);
        if value == 0.0 {
            // What a provider charged is known without a price.
            self.value += own.usage.cost;
            self.plain += own.usage.cost;
            self.unknown += if own.usage.cost > 0.0 {
                0
            } else {
                all(&own.usage)
            };
            return;
        }
        self.value += value;
        self.plain += price(Usage {
            input: own.usage.input + own.usage.read + own.usage.write,
            read: 0,
            write: 0,
            ..own.usage
        });
    }

    fn told(&self) -> Value {
        json!({"tokens":self.usage.tokens(),"all":all(&self.usage),"replies":self.replies,
            "value":self.value,"saved":self.plain-self.value,"unknown":self.unknown})
    }
}

/// Reads a part at a time, so that conversations at work go on.
async fn each(
    host: &Shared,
    from: i64,
    mut seen: impl FnMut(&Spent, &Known),
) -> Result<(), Failure> {
    let mut models = HashMap::<(String, String), Known>::new();
    let mut after = Some(0);
    while let Some(at) = after {
        let read = host.read(move |db| db.spent(from, at).map_err(|_| unavailable()));
        let (rows, next) = read.await?;
        for own in rows.iter().filter(|own| all(&own.usage) > 0) {
            let key = (own.provider.clone(), own.model.clone());
            let model = models
                .entry(key)
                .or_insert_with(|| known(host, &own.provider, &own.model));
            seen(own, model);
        }
        after = next;
    }
    Ok(())
}

/// Conversations without a project are together.
fn place(project: &str) -> &str {
    let none = project.starts_with("scratch-") || project == "global";
    if none { "" } else { project }
}

async fn names(host: &Shared) -> Result<HashMap<String, String>, Failure> {
    host.read(|db| db.project_names().map_err(|_| unavailable()))
        .await
}

/// The projects that used a provider since a time, each with its share of the value.
pub async fn shares(host: &Shared, provider: &str, from: i64) -> Result<Value, Failure> {
    let mut projects = BTreeMap::<String, Sum>::new();
    each(host, from, |own, known| {
        if own.provider == provider {
            let sum = projects.entry(place(&own.project).to_owned()).or_default();
            sum.add(own, known);
        }
    })
    .await?;
    let total = projects.values().map(|own| own.value).sum::<f64>();
    let names = names(host).await?;
    let mut rows = projects.into_iter().collect::<Vec<_>>();
    rows.sort_by(|(_, a), (_, b)| b.value.total_cmp(&a.value));
    let rows = rows.into_iter().filter(|(_, own)| own.value > 0.0);
    Ok(rows
        .map(|(id, own)| json!({"name":names.get(&id),"share":own.value/total}))
        .collect())
}

/// The start of what is asked: of an hour, or of a day.
fn start(now: &ZonedDateTime, days: i64) -> Result<ZonedDateTime, jiff::Error> {
    if days == 1 {
        now.round(
            jiff::ZonedDateTimeRound::new()
                .smallest(Unit::Hour)
                .mode(jiff::RoundMode::Trunc),
        )?
        .checked_sub(23.hours())
    } else {
        now.start_of_day()?.checked_sub((days - 1).days())
    }
}

pub async fn show(State(host): State<Shared>, Query(asked): Query<Asked>) -> Reply {
    if !(1..=LONGEST).contains(&asked.days) {
        return Err(invalid());
    }
    let zone = TimeZone::system();
    let now = Timestamp::now().to_zoned_datetime(zone.clone());
    let first = start(&now, asked.days).map_err(|_| unavailable())?;
    let hours = asked.days == 1;
    // Each day starts where it does, also when clocks change.
    let mut starts = Vec::new();
    let mut at = first.clone();
    while at <= now {
        starts.push(at.timestamp().as_millisecond());
        let span = if hours { 1.hour() } else { 1.day() };
        at = at.checked_add(span).map_err(|_| unavailable())?;
    }
    let mut total = Sum::default();
    let mut buckets = vec![BTreeMap::<String, Sum>::new(); starts.len()];
    let mut makers = BTreeMap::<String, Sum>::new();
    let mut models = BTreeMap::<(String, String), Sum>::new();
    let mut projects = BTreeMap::<String, (Sum, BTreeSet<String>)>::new();
    let mut sessions = HashMap::<String, (Sum, String, BTreeMap<(String, String), u64>)>::new();
    let from = first.timestamp().as_millisecond();
    each(&host, from, |own, known| {
        let project = place(&own.project);
        let seen = projects.entry(project.to_owned()).or_default();
        seen.0.add(own, known);
        seen.1.insert(own.session.clone());
        if asked.project.as_deref().is_some_and(|only| only != project) {
            return;
        }
        total.add(own, known);
        let model = (known.maker.clone(), known.name.clone());
        makers
            .entry(known.maker.clone())
            .or_default()
            .add(own, known);
        let bucket = starts.partition_point(|start| *start <= own.at);
        if let Some(bucket) = buckets.get_mut(bucket.saturating_sub(1)) {
            bucket
                .entry(known.maker.clone())
                .or_default()
                .add(own, known);
        }
        models.entry(model.clone()).or_default().add(own, known);
        if own.project.starts_with(PASSING) {
            return;
        }
        let session = sessions.entry(own.session.clone()).or_default();
        session.0.add(own, known);
        project.clone_into(&mut session.1);
        *session.2.entry(model).or_default() += all(&own.usage);
    })
    .await?;

    let names = names(&host).await?;
    let conversations = sessions.len();
    let size = |own: &Sum| std::cmp::Reverse(all(&own.usage));
    let mut sessions = sessions.into_iter().collect::<Vec<_>>();
    sessions.sort_by_key(|(id, own)| (size(&own.0), id.clone()));
    sessions.truncate(SHOWN);
    let ids = sessions
        .iter()
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    let titles = host
        .read(move |db| db.session_titles(&ids).map_err(|_| unavailable()))
        .await?;
    let sessions = sessions.into_iter().map(|(id, (sum, project, models))| {
        let main = models.into_iter().max_by_key(|(_, tokens)| *tokens);
        let (maker, model) = main.map(|(own, _)| own).unwrap_or_default();
        let mut told = sum.told();
        told["title"] = json!(titles.get(&id));
        told["id"] = json!(id);
        told["project"] = json!(names.get(&project));
        told["maker"] = json!(maker);
        told["model"] = json!(model);
        told
    });
    let mut models = models.into_iter().collect::<Vec<_>>();
    models.sort_by_key(|(_, own)| size(own));
    let models = models.into_iter().map(|((maker, name), sum)| {
        let mut told = sum.told();
        told["maker"] = json!(maker);
        told["name"] = json!(name);
        told
    });
    let mut projects = projects.into_iter().collect::<Vec<_>>();
    projects.sort_by_key(|(_, (own, _))| size(own));
    let projects = projects.into_iter().map(|(id, (sum, sessions))| {
        let mut told = sum.told();
        told["name"] = json!(names.get(&id));
        told["id"] = json!(id);
        told["conversations"] = json!(sessions.len());
        told
    });
    let mut makers = makers.into_iter().collect::<Vec<_>>();
    makers.sort_by_key(|(_, own)| size(own));
    let buckets = starts.iter().zip(buckets).map(|(at, own)| {
        let own = own.into_iter();
        let own = own.map(|(maker, sum)| (maker, json!({"all":all(&sum.usage),"value":sum.value})));
        json!({"at":at,"makers":own.collect::<serde_json::Map<_, _>>()})
    });
    let mut total = total.told();
    total["conversations"] = json!(conversations);
    Ok(Json(json!({"data":{
        "hours":hours,"total":total,"buckets":buckets.collect::<Vec<_>>(),
        "makers":makers.into_iter().map(|(name, _)| name).collect::<Vec<_>>(),
        "models":models.collect::<Vec<_>>(),"projects":projects.collect::<Vec<_>>(),
        "conversations":sessions.collect::<Vec<_>>(),
    }})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_is_its_last_hours_and_more_are_whole_days() {
        let now = "2026-10-26T14:37:00[Europe/Paris]"
            .parse::<ZonedDateTime>()
            .unwrap();
        let told = |days| start(&now, days).unwrap().to_string();
        assert_eq!(told(1), "2026-10-25T15:00:00+01:00[Europe/Paris]");
        // The clocks changed in between.
        assert_eq!(told(7), "2026-10-20T00:00:00+02:00[Europe/Paris]");
    }
}
