//! Questions the user answers in a form, and what makes an answer valid. Behaves as
//! `packages/core/src/form.ts` does. Forms live in memory: whoever asked is gone after a restart.
use super::{
    Failure, Reply, Shared, events::Feed, failure, interactive::key, invalid,
    read::require_session, terminal::Scope, unavailable,
};
use arccode_server::conversation::id;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

/// The owner of forms no conversation can be named for.
pub const GLOBAL: &str = "global";
/// Clients can still read a settled form for this long.
const RETENTION: Duration = Duration::from_secs(600);
const PENDING: usize = 256;

#[derive(Deserialize)]
struct Choice {
    value: String,
}

#[derive(Deserialize)]
struct When {
    key: String,
    op: Op,
    value: Value,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Op {
    Eq,
    Neq,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    String,
    Number,
    Integer,
    Boolean,
    Multiselect,
    External,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
enum Format {
    Email,
    Uri,
    Date,
    DateTime,
}

/// What the answer to a field is checked against. The rest is only shown.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Field {
    key: String,
    r#type: Kind,
    url: Option<String>,
    #[serde(default)]
    required: bool,
    when: Option<Vec<When>>,
    format: Option<Format>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    pattern: Option<String>,
    options: Option<Vec<Choice>>,
    #[serde(default)]
    custom: bool,
    minimum: Option<f64>,
    maximum: Option<f64>,
    min_items: Option<usize>,
    max_items: Option<usize>,
}

fn fields(form: &Value) -> Result<Vec<Field>, String> {
    let fields = Vec::<Field>::deserialize(&form["fields"]).map_err(|error| error.to_string())?;
    if fields.is_empty() {
        return Err("Form must have at least one field".into());
    }
    for (index, field) in fields.iter().enumerate() {
        let key = &field.key;
        let earlier = &fields[..index];
        if earlier.iter().any(|own| own.key == *key) {
            return Err(format!("Duplicate form field key: {key}"));
        }
        match field.r#type {
            Kind::External if field.url.is_none() => {
                return Err(format!("Missing address of form field: {key}"));
            }
            Kind::Multiselect if field.options.is_none() => {
                return Err(format!("Missing options of form field: {key}"));
            }
            Kind::External => continue,
            _ => {}
        }
        for when in field.when.iter().flatten() {
            let target = earlier.iter().find(|own| own.key == when.key);
            let Some(target) = target.filter(|own| own.r#type != Kind::External) else {
                return Err(format!(
                    "Form field condition must reference an earlier field: {key} -> {}",
                    when.key
                ));
            };
            if let Some(wrong) = target.mismatch(&when.value) {
                return Err(format!("{wrong}: {key} -> {}", when.key));
            }
        }
    }
    Ok(fields)
}

impl Field {
    fn offers(&self, value: &str) -> bool {
        let mut options = self.options.iter().flatten();
        options.any(|option| option.value == value)
    }

    /// Why a condition on this field could never hold.
    fn mismatch(&self, value: &Value) -> Option<&'static str> {
        match self.r#type {
            Kind::Boolean if !value.is_boolean() => {
                Some("Form field condition value must be a boolean")
            }
            Kind::Number | Kind::Integer if !value.is_number() => {
                Some("Form field condition value must be a number")
            }
            Kind::String | Kind::Multiselect => {
                let Some(text) = value.as_str() else {
                    return Some("Form field condition value must be a string");
                };
                let closed = self.options.is_some() && !self.custom;
                (closed && !self.offers(text))
                    .then_some("Form field condition value must be one of the field's options")
            }
            _ => None,
        }
    }

    /// Whether the field is shown, given the other answers.
    fn active(&self, answer: &Map<String, Value>) -> bool {
        self.when.iter().flatten().all(|when| {
            let Some(value) = answer.get(&when.key) else {
                return false;
            };
            let hit = match value.as_array() {
                Some(items) => items.contains(&when.value),
                None => same(value, &when.value),
            };
            hit == (when.op == Op::Eq)
        })
    }

    fn check(&self, value: &Value) -> Result<(), String> {
        let key = &self.key;
        let wrong = |what: &str| Err(format!("{what}: {key}"));
        match self.r#type {
            Kind::External => Ok(()),
            Kind::Boolean if value.is_boolean() => Ok(()),
            Kind::Boolean => wrong("Expected boolean for form field"),
            Kind::Number | Kind::Integer => {
                let Some(number) = value.as_f64() else {
                    return wrong("Expected number for form field");
                };
                if self.r#type == Kind::Integer && number.fract() != 0.0 {
                    return wrong("Expected integer for form field");
                }
                if self.minimum.is_some_and(|least| number < least) {
                    return wrong("Form field is too small");
                }
                if self.maximum.is_some_and(|most| number > most) {
                    return wrong("Form field is too large");
                }
                Ok(())
            }
            Kind::Multiselect => {
                let items = value.as_array();
                let items = items
                    .and_then(|items| items.iter().map(Value::as_str).collect::<Option<Vec<_>>>());
                let Some(items) = items else {
                    return wrong("Expected string array for form field");
                };
                if self.required && items.is_empty() {
                    return wrong("Missing required form field");
                }
                if self.min_items.is_some_and(|least| items.len() < least) {
                    return wrong("Too few selections for form field");
                }
                if self.max_items.is_some_and(|most| items.len() > most) {
                    return wrong("Too many selections for form field");
                }
                if !self.custom && !items.iter().all(|item| self.offers(item)) {
                    return wrong("Invalid option for form field");
                }
                Ok(())
            }
            Kind::String => match value.as_str() {
                Some(text) => self.check_text(text),
                None => wrong("Expected string for form field"),
            },
        }
    }

    fn check_text(&self, text: &str) -> Result<(), String> {
        let key = &self.key;
        let wrong = |what: &str| Err(format!("{what}: {key}"));
        if self.required && text.is_empty() {
            return wrong("Missing required form field");
        }
        let length = text.encode_utf16().count();
        if self.min_length.is_some_and(|least| length < least) {
            return wrong("Form field is too short");
        }
        if self.max_length.is_some_and(|most| length > most) {
            return wrong("Form field is too long");
        }
        if let Some(pattern) = &self.pattern {
            // Servers write these for JavaScript, whose syntax `regex` does not cover.
            let Ok(pattern) = regress::Regex::new(pattern) else {
                return wrong("Form field has invalid pattern");
            };
            if pattern.find(text).is_none() {
                return wrong("Form field does not match pattern");
            }
        }
        match self.format {
            Some(Format::Email) if !email(text) => return wrong("Expected email for form field"),
            Some(Format::Uri) if url::Url::parse(text).is_err() => {
                return wrong("Expected URI for form field");
            }
            Some(Format::Date) if !date(text) => return wrong("Expected date for form field"),
            Some(Format::DateTime) if !moment(text) => {
                return wrong("Expected date-time for form field");
            }
            _ => {}
        }
        if self.options.is_some() && !self.custom && !self.offers(text) {
            return wrong("Invalid option for form field");
        }
        Ok(())
    }
}

/// `1` and `1.0` are one number to clients.
fn same(left: &Value, right: &Value) -> bool {
    match (left.as_f64(), right.as_f64()) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

fn email(text: &str) -> bool {
    let Some((name, place)) = text.split_once('@') else {
        return false;
    };
    let dot = |(at, _): (usize, &str)| at > 0 && at + 1 < place.len();
    !name.is_empty()
        && !place.contains('@')
        && !text.contains(char::is_whitespace)
        && place.match_indices('.').any(dot)
}

fn date(text: &str) -> bool {
    text.len() == 10 && NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

fn moment(text: &str) -> bool {
    let local = ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"];
    let zoned = ["%Y-%m-%dT%H:%M:%S%.f%#z", "%Y-%m-%dT%H:%M%#z"];
    DateTime::parse_from_rfc3339(text).is_ok()
        || date(text)
        || local
            .iter()
            .any(|form| NaiveDateTime::parse_from_str(text, form).is_ok())
        || zoned
            .iter()
            .any(|form| DateTime::parse_from_str(text, form).is_ok())
}

fn check(fields: &[Field], answer: &Map<String, Value>) -> Result<(), String> {
    let known = |key: &String| fields.iter().any(|field| field.key == *key);
    if let Some(key) = answer.keys().find(|key| !known(key)) {
        return Err(format!("Unknown form field: {key}"));
    }
    for field in fields {
        let key = &field.key;
        let value = answer.get(key);
        if field.r#type == Kind::External {
            if value != Some(&Value::Bool(true)) {
                return Err(format!("External form field must be acknowledged: {key}"));
            }
            continue;
        }
        let active = field.active(answer);
        match value {
            None if field.required && active => {
                return Err(format!("Missing required form field: {key}"));
            }
            None => {}
            Some(_) if !active => return Err(format!("Form field is not active: {key}")),
            Some(value) => field.check(value)?,
        }
    }
    Ok(())
}

/// How a form ended.
pub enum Outcome {
    Answered(Map<String, Value>),
    /// With the reason a client gave, when nobody was there to answer.
    Cancelled(Option<String>),
}

struct Entry {
    form: Value,
    feed: Feed,
    /// `pending` until it is settled.
    state: Value,
    settled: Option<Instant>,
    asker: Option<oneshot::Sender<Outcome>>,
}

type Entries = BTreeMap<String, Entry>;

/// The forms of every project, and where this project tells about its own.
#[derive(Clone)]
pub struct Forms {
    entries: Arc<Mutex<Entries>>,
    feed: Feed,
}

/// Takes the form back when whoever asked no longer waits.
struct Waiting<'a> {
    forms: &'a Forms,
    id: &'a str,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut entries = self.forms.lock();
        if let Some(entry) = entries.get_mut(self.id) {
            entry.cancel(None);
        }
    }
}

impl Entry {
    fn pending(&self) -> bool {
        self.settled.is_none()
    }

    fn sid(&self) -> &Value {
        &self.form["sessionID"]
    }

    fn settle(&mut self, state: Value, outcome: Outcome) {
        self.state = state;
        self.settled = Some(Instant::now());
        if let Some(asker) = self.asker.take() {
            // Nobody waits any more when the execution was interrupted meanwhile.
            let _ = asker.send(outcome);
        }
    }

    fn cancel(&mut self, message: Option<String>) {
        if !self.pending() {
            return;
        }
        let mut state = json!({"status":"cancelled"});
        if let Some(message) = &message {
            state["message"] = json!(message);
        }
        let body = json!({"id":self.form["id"],"sessionID":self.sid()});
        self.feed.send("form.cancelled", &body);
        self.settle(state, Outcome::Cancelled(message));
    }

    fn answer(&mut self, answer: Map<String, Value>) -> Result<(), String> {
        check(&fields(&self.form)?, &answer)?;
        let body = json!({"id":self.form["id"],"sessionID":self.sid(),"answer":answer});
        self.feed.send("form.replied", &body);
        let state = json!({"status":"answered","answer":answer});
        self.settle(state, Outcome::Answered(answer));
        Ok(())
    }
}

pub enum Refused {
    Taken,
    Full,
    Invalid(String),
}

impl Forms {
    pub fn new(feed: Feed) -> Self {
        Self {
            entries: Arc::default(),
            feed,
        }
    }

    pub fn scoped(&self, feed: Feed) -> Self {
        Self {
            entries: self.entries.clone(),
            feed,
        }
    }

    /// Takes back the questions a conversation waits on, with the reason its model reads.
    pub fn release(&self, sid: &str, kind: &str, reason: &str) {
        for entry in self.lock().values_mut() {
            if entry.sid() == sid && entry.form["metadata"]["kind"] == kind {
                entry.cancel(Some(reason.to_owned()));
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Entries> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let fresh = |at: Instant| at.elapsed() < RETENTION;
        entries.retain(|_, entry| entry.settled.is_none_or(fresh));
        entries
    }

    fn open(&self, form: Value, asker: Option<oneshot::Sender<Outcome>>) -> Result<(), Refused> {
        fields(&form).map_err(Refused::Invalid)?;
        let id = form["id"].as_str().unwrap_or_default().to_owned();
        let mut entries = self.lock();
        if entries.contains_key(&id) {
            return Err(Refused::Taken);
        }
        if entries.values().filter(|entry| entry.pending()).count() >= PENDING {
            return Err(Refused::Full);
        }
        self.feed.send("form.created", &json!({"form":form}));
        let entry = Entry {
            form,
            feed: self.feed.clone(),
            state: json!({"status":"pending"}),
            settled: None,
            asker,
        };
        entries.insert(id, entry);
        Ok(())
    }

    /// Shows a form and waits until it is settled. Dropping the future takes the form back.
    pub fn ask(
        &self,
        id: String,
        sid: &str,
        title: &str,
        metadata: &Value,
        fields: &[Value],
    ) -> impl Future<Output = Result<Outcome, Refused>> + Send {
        let form =
            json!({"id":id,"sessionID":sid,"title":title,"metadata":metadata,"fields":fields});
        async move {
            let (send, receive) = oneshot::channel();
            self.open(form, Some(send))?;
            let _waiting = Waiting {
                forms: self,
                id: &id,
            };
            Ok(receive.await.unwrap_or(Outcome::Cancelled(None)))
        }
    }

    /// Takes back what a session asked.
    pub fn leave(&self, sid: &str) {
        let mut entries = self.lock();
        for entry in entries.values_mut().filter(|entry| entry.sid() == sid) {
            entry.cancel(None);
        }
    }

    /// Answers for the user, who did what was asked elsewhere.
    pub fn acknowledge(&self, id: &str, key: &str) {
        let mut entries = self.lock();
        if let Some(entry) = entries.get_mut(id).filter(|entry| entry.pending()) {
            let answer = Map::from_iter([(key.to_owned(), Value::Bool(true))]);
            if let Err(error) = entry.answer(answer) {
                eprintln!("ArcCode could not settle a form: {error}");
            }
        }
    }

    /// What waits for an answer, in every folder.
    pub fn all(&self) -> Vec<Value> {
        self.pending(|_| true)
    }

    fn pending(&self, wanted: impl Fn(&Entry) -> bool) -> Vec<Value> {
        let entries = self.lock();
        let entries = entries.values().filter(|entry| entry.pending());
        let entries = entries.filter(|entry| wanted(entry));
        entries.map(|entry| entry.form.clone()).collect()
    }

    /// Runs `work` on a form of this session.
    fn with<T>(
        &self,
        sid: &str,
        id: &str,
        work: impl FnOnce(&mut Entry) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let mut entries = self.lock();
        let entry = entries.get_mut(id).filter(|entry| entry.sid() == sid);
        work(entry.ok_or_else(|| {
            let text = format!("Form not found: {id}");
            refusal(StatusCode::NOT_FOUND, "FormNotFoundError", id, &text)
        })?)
    }
}

fn refusal(status: StatusCode, tag: &str, id: &str, message: &str) -> Failure {
    Failure(status, json!({"_tag":tag,"id":id,"message":message}))
}

fn unsettled(entry: &Entry, id: &str) -> Result<(), Failure> {
    if entry.pending() {
        return Ok(());
    }
    let text = format!("Form already settled: {id}");
    let tag = "FormAlreadySettledError";
    Err(refusal(StatusCode::CONFLICT, tag, id, &text))
}

/// Every form waiting in a project.
pub async fn waiting(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let directory = &host.feed.directory;
    let found = host
        .forms
        .pending(|entry| entry.feed.directory == *directory);
    Ok(Json(
        json!({"location":{"directory":directory},"data":found}),
    ))
}

/// The project of a session. The forms of MCP servers belong to none.
async fn owner(host: &Shared, sid: &str) -> Result<Shared, Failure> {
    if sid == GLOBAL {
        return Ok(host.clone());
    }
    let owner = sid.to_owned();
    host.read(move |db| require_session(db, &owner)).await?;
    host.owner(sid).await
}

pub async fn list(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    let host = owner(&host, &sid).await?;
    let found = host.forms.pending(|entry| entry.sid() == sid.as_str());
    Ok(Json(json!({"data":found})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    id: Option<String>,
    title: String,
    metadata: Option<Map<String, Value>>,
    fields: Vec<Value>,
}

pub async fn create(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Create>,
) -> Reply {
    let host = owner(&host, &sid).await?;
    let id = key(input.id, "frm_")?;
    let mut form = json!({"id":id,"sessionID":sid,"title":input.title,"fields":input.fields});
    if let Some(metadata) = input.metadata {
        form["metadata"] = Value::Object(metadata);
    }
    let opened = host.forms.open(form.clone(), None);
    opened.map_err(|refused| match refused {
        Refused::Taken => failure(
            StatusCode::CONFLICT,
            "ConflictError",
            &format!("Form already exists: {id}"),
        ),
        Refused::Full => unavailable(),
        Refused::Invalid(reason) => Failure(
            StatusCode::BAD_REQUEST,
            json!({"_tag":"InvalidRequestError","message":reason,"field":"fields"}),
        ),
    })?;
    Ok(Json(json!({"data":form})))
}

pub async fn get(State(host): State<Shared>, Path((sid, id)): Path<(String, String)>) -> Reply {
    host.forms.with(&sid, &id, |entry| {
        let mut form = entry.form.clone();
        form["state"] = entry.state.clone();
        Ok(Json(json!({"data":form})))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    answer: Map<String, Value>,
}

pub async fn reply(
    State(host): State<Shared>,
    Path((sid, id)): Path<(String, String)>,
    Json(input): Json<Answer>,
) -> Result<StatusCode, Failure> {
    host.forms.with(&sid, &id, |entry| {
        unsettled(entry, &id)?;
        entry.answer(input.answer).map_err(|reason| {
            let tag = "FormInvalidAnswerError";
            refusal(StatusCode::BAD_REQUEST, tag, &id, &reason)
        })?;
        Ok(StatusCode::NO_CONTENT)
    })
}

pub async fn cancel(
    State(host): State<Shared>,
    Path((sid, id)): Path<(String, String)>,
    Query(mut query): Query<HashMap<String, String>>,
) -> Result<StatusCode, Failure> {
    host.forms.with(&sid, &id, |entry| {
        unsettled(entry, &id)?;
        entry.cancel(query.remove("message"));
        Ok(StatusCode::NO_CONTENT)
    })
}

/// A new form ID.
pub fn fresh() -> Result<String, Failure> {
    id("frm").map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(list: Value) -> Result<Vec<Field>, String> {
        fields(&json!({"fields":list}))
    }

    fn verdict(list: &Value, answer: Value) -> String {
        let Value::Object(answer) = answer else {
            panic!("an answer is an object")
        };
        check(&read(list.clone()).unwrap(), &answer)
            .err()
            .unwrap_or_default()
    }

    #[test]
    fn answers_are_checked_against_their_field() {
        let one = |mut field: Value, value: Value| {
            field["key"] = json!("a");
            verdict(&json!([field]), json!({"a":value}))
        };
        let cases = [
            (
                json!({"type":"string","minLength":2}),
                json!("é"),
                "Form field is too short: a",
            ),
            (
                json!({"type":"string","maxLength":1}),
                json!("😀"),
                "Form field is too long: a",
            ),
            (
                json!({"type":"string","pattern":"^(?!no)"}),
                json!("not"),
                "Form field does not match pattern: a",
            ),
            (
                json!({"type":"string","pattern":"^(?!no)"}),
                json!("yes"),
                "",
            ),
            (
                json!({"type":"string","pattern":"("}),
                json!("x"),
                "Form field has invalid pattern: a",
            ),
            (
                json!({"type":"string","format":"email"}),
                json!("a@b.c"),
                "",
            ),
            (
                json!({"type":"string","format":"email"}),
                json!("a@b."),
                "Expected email for form field: a",
            ),
            (
                json!({"type":"string","format":"uri"}),
                json!("nowhere"),
                "Expected URI for form field: a",
            ),
            (
                json!({"type":"string","format":"date"}),
                json!("2026-02-30"),
                "Expected date for form field: a",
            ),
            (
                json!({"type":"string","format":"date-time"}),
                json!("2026-02-03T10:00"),
                "",
            ),
            (
                json!({"type":"string","format":"date-time"}),
                json!("2026-02-03T10:00Z"),
                "",
            ),
            (
                json!({"type":"string","format":"date-time"}),
                json!("soon"),
                "Expected date-time for form field: a",
            ),
            (
                json!({"type":"string","options":[{"value":"x","label":"X"}]}),
                json!("y"),
                "Invalid option for form field: a",
            ),
            (
                json!({"type":"string","custom":true,"options":[{"value":"x","label":"X"}]}),
                json!("y"),
                "",
            ),
            (
                json!({"type":"integer"}),
                json!(1.5),
                "Expected integer for form field: a",
            ),
            (json!({"type":"integer"}), json!(2.0), ""),
            (
                json!({"type":"number","maximum":3}),
                json!(4),
                "Form field is too large: a",
            ),
            (
                json!({"type":"boolean"}),
                json!("true"),
                "Expected boolean for form field: a",
            ),
            (
                json!({"type":"multiselect","options":[],"minItems":1}),
                json!([]),
                "Too few selections for form field: a",
            ),
            (
                json!({"type":"multiselect","options":[]}),
                json!([1]),
                "Expected string array for form field: a",
            ),
            (
                json!({"type":"external","url":"https://a.test"}),
                json!(false),
                "External form field must be acknowledged: a",
            ),
        ];
        for (field, value, wanted) in cases {
            assert_eq!(one(field.clone(), value.clone()), wanted, "{field} {value}");
        }
    }

    #[test]
    fn hidden_fields_are_neither_required_nor_answered() {
        let list = json!([
            {"key":"kind","type":"string","required":true,"options":[{"value":"a","label":"A"},{"value":"b","label":"B"}]},
            {"key":"more","type":"string","required":true,"when":[{"key":"kind","op":"eq","value":"b"}]}
        ]);
        assert_eq!(verdict(&list, json!({"kind":"a"})), "");
        let wanted = "Missing required form field: more";
        assert_eq!(verdict(&list, json!({"kind":"b"})), wanted);
        let wanted = "Form field is not active: more";
        assert_eq!(verdict(&list, json!({"kind":"a","more":"x"})), wanted);
        assert_eq!(
            verdict(&list, json!({"other":1})),
            "Unknown form field: other"
        );

        for (list, wanted) in [
            (json!([]), "Form must have at least one field"),
            (
                json!([{"key":"a","type":"boolean"},{"key":"a","type":"boolean"}]),
                "Duplicate form field key: a",
            ),
            (
                json!([{"key":"a","type":"boolean","when":[{"key":"b","op":"eq","value":true}]},{"key":"b","type":"boolean"}]),
                "Form field condition must reference an earlier field: a -> b",
            ),
            (
                json!([{"key":"a","type":"boolean"},{"key":"b","type":"boolean","when":[{"key":"a","op":"neq","value":1}]}]),
                "Form field condition value must be a boolean: b -> a",
            ),
        ] {
            assert_eq!(read(list).err().unwrap(), wanted);
        }
    }
}
