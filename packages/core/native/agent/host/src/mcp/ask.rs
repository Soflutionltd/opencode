//! What a server can ask of this side: the project's folder, and input from the user.
use crate::forms::{self, Forms, Outcome};
use rmcp::model::{ErrorCode, ErrorData};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex, PoisonError},
};

/// The only field of a form that sends the user to an address.
const PAGE: &str = "elicitation";

pub struct Desk {
    pub server: String,
    /// The project's folder, as a URL.
    pub root: String,
    pub forms: Forms,
    /// The forms of pages the server will say are done, by the server's own ID.
    pages: Mutex<BTreeMap<String, String>>,
}

/// Forgets a page once nobody waits for it.
struct Page<'a>(&'a Desk, &'a str);

impl Drop for Page<'_> {
    fn drop(&mut self) {
        self.0.pages().remove(self.1);
    }
}

fn internal(text: &str) -> ErrorData {
    ErrorData::new(ErrorCode::INTERNAL_ERROR, text.to_owned(), None)
}

impl Desk {
    pub fn new(server: String, root: String, forms: Forms) -> Self {
        Self {
            server,
            root,
            forms,
            pages: Mutex::default(),
        }
    }

    fn pages(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.pages.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Dropping the future takes back what the user was shown.
    pub async fn answer(&self, method: &str, params: &Value) -> Result<Value, ErrorData> {
        match method {
            "ping" => Ok(json!({})),
            "roots/list" => Ok(json!({"roots":[{"uri":self.root}]})),
            "elicitation/create" => self.elicit(params).await,
            method => Err(ErrorData::new(
                ErrorCode::METHOD_NOT_FOUND,
                format!("Not supported by this client: {method}"),
                None,
            )),
        }
    }

    async fn elicit(&self, params: &Value) -> Result<Value, ErrorData> {
        let mut about =
            json!({"kind":"mcp-elicitation","server":self.server,"message":params["message"]});
        let id = forms::fresh().map_err(|_| internal("No form ID"))?;
        if params["mode"] == "url" {
            let own = params["elicitationId"].as_str().unwrap_or_default();
            let _page = (!own.is_empty()).then(|| {
                about["elicitationID"] = json!(own);
                self.pages().insert(own.to_owned(), id.clone());
                Page(self, own)
            });
            let field = json!({"key":PAGE,"type":"external","url":params["url"]});
            return Ok(match self.ask(id, &about, &[field]).await? {
                Outcome::Answered(_) => json!({"action":"accept"}),
                Outcome::Cancelled(_) => json!({"action":"cancel"}),
            });
        }
        let schema = &params["requestedSchema"];
        let required = schema["required"].as_array();
        let fields = schema["properties"].as_object().into_iter().flatten();
        let fields = fields.map(|(key, property)| {
            let required = required.is_some_and(|names| names.iter().any(|name| name == key));
            field(key, property, required)
        });
        let fields = fields.collect::<Vec<_>>();
        if fields.is_empty() {
            return Ok(json!({"action":"accept","content":{}}));
        }
        Ok(match self.ask(id, &about, &fields).await? {
            Outcome::Answered(content) => json!({"action":"accept","content":content}),
            Outcome::Cancelled(_) => json!({"action":"cancel"}),
        })
    }

    async fn ask(&self, id: String, about: &Value, fields: &[Value]) -> Result<Outcome, ErrorData> {
        let title = format!("{} is requesting input", self.server);
        // The protocol does not say which conversation a request belongs to.
        let asked = self.forms.ask(id, forms::GLOBAL, &title, about, fields);
        asked.await.map_err(|refused| match refused {
            forms::Refused::Invalid(reason) => {
                ErrorData::new(ErrorCode::INVALID_PARAMS, reason, None)
            }
            _ => internal("Too many forms are waiting"),
        })
    }

    /// The server says the user finished on the page it sent them to.
    pub fn finished(&self, own: &str) {
        let id = self.pages().get(own).cloned();
        if let Some(id) = id {
            self.forms.acknowledge(&id, PAGE);
        }
    }
}

/// Titles some servers generate from the schema, such as "string with format email".
static MACHINE: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^(boolean|string|number|integer|array|object)(\s+with\b.*|\s+in\b.*)?$")
        .ok()
});

fn field(key: &str, property: &Value, required: bool) -> Value {
    let about = property["description"].as_str();
    let machine = |title: &str| {
        MACHINE
            .as_ref()
            .is_some_and(|own| own.is_match(title.trim()))
    };
    let title = property["title"].as_str();
    let title = title.filter(|title| !title.is_empty() && !machine(title));
    let title = title.or(about).unwrap_or(key);
    let mut field = Map::from_iter([
        ("key".to_owned(), json!(key)),
        ("title".to_owned(), json!(title)),
    ]);
    if let Some(about) = about.filter(|about| *about != title) {
        field.insert("description".into(), json!(about));
    }
    if required {
        field.insert("required".into(), json!(true));
    }
    let kind = property["type"].as_str().unwrap_or("string");
    let (kind, kept, options): (_, &[&str], _) = match kind {
        "boolean" => (kind, &["default"], None),
        "number" | "integer" => (kind, &["minimum", "maximum", "default"], None),
        "array" => {
            let items = &property["items"];
            let options = titled(&items["anyOf"]).or_else(|| plain(&items["enum"], &Value::Null));
            let kept = &["minItems", "maxItems", "default"];
            ("multiselect", kept, Some(options.unwrap_or_default()))
        }
        _ => {
            let options = titled(&property["oneOf"]);
            let options = options.or_else(|| plain(&property["enum"], &property["enumNames"]));
            let kept = &["format", "minLength", "maxLength", "default"];
            ("string", kept, options)
        }
    };
    field.insert("type".into(), json!(kind));
    for name in kept {
        if let Some(value) = property.get(name).filter(|value| !value.is_null()) {
            field.insert((*name).into(), value.clone());
        }
    }
    if let Some(options) = options {
        field.insert("options".into(), json!(options));
        field.insert("custom".into(), json!(false));
    }
    Value::Object(field)
}

fn titled(list: &Value) -> Option<Vec<Value>> {
    let options = list.as_array()?.iter();
    let options = options.map(|own| json!({"value":own["const"],"label":own["title"]}));
    Some(options.collect())
}

fn plain(list: &Value, names: &Value) -> Option<Vec<Value>> {
    let options = list.as_array()?.iter().enumerate();
    let options = options.map(|(index, value)| {
        let name = names[index].as_str().map(Value::from);
        json!({"value":value,"label":name.unwrap_or_else(|| value.clone())})
    });
    Some(options.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_properties_become_fields() {
        let cases = [
            (
                json!({"type":"string","title":"String with format email","description":"Your address","format":"email"}),
                json!({"key":"k","title":"Your address","type":"string","format":"email","required":true}),
            ),
            (
                json!({"type":"string","title":"Color","description":"Pick","enum":["r","g"],"enumNames":["Red"]}),
                json!({"key":"k","title":"Color","description":"Pick","type":"string","required":true,"custom":false,
                    "options":[{"value":"r","label":"Red"},{"value":"g","label":"g"}]}),
            ),
            (
                json!({"type":"array","minItems":1,"items":{"anyOf":[{"const":"a","title":"A"}]}}),
                json!({"key":"k","title":"k","type":"multiselect","required":true,"minItems":1,"custom":false,
                    "options":[{"value":"a","label":"A"}]}),
            ),
        ];
        for (property, wanted) in cases {
            assert_eq!(field("k", &property, true), wanted);
        }
    }
}
