//! `classify`: labels content and gives probabilities, as `packages/core/src/tool/plugin/classify.ts`.
use super::{Given, Kind, again, choose};
use crate::{Shared, builtin::Halt, interactive::Call, unavailable};
use arccode_agent_engine::provider::Reconnect;
use opencode_ai::{DecisionAnswer, DecisionPart, DecisionQuestion, DecisionRequest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(120);
const PARTS: &str = "Expected { type: \"text\", text } or { type: \"json\", value }. To classify one object, pass it as input itself.";
const QUESTION: &str = "Expected a question object, e.g. { type: \"predicate\", name: \"bug\", instructions: \"The text is a bug report.\" }";

pub fn about() -> (String, Value, Value) {
    let description = [
        "A fast classifier: labels content, answers yes/no and rates on a scale, with probabilities instead of text. It can't reason or write.",
        "Use it instead of judging items yourself to label, filter or rate many of them, or for a calibrated yes/no.",
        "\"predicate\": how likely a statement is true. \"choice\": one value from a fixed set. \"score\": ordered levels, lowest first.",
        "Split vague judgments into small checkable ones and combine them in code: instead of \"Is this review negative?\", ask \"The reviewer asks for a refund.\", \"The reviewer mentions a defect.\" and score their tone.",
        "Ask every question about one input in one call; run inputs in parallel.",
    ];
    let text = || json!({"type":"string"});
    let only = |name: &str| json!({"type":"string","enum":[name]});
    let shape = |needed: &[&str], fields: Value| json!({"type":"object","required":needed,"properties":fields,"additionalProperties":false});
    let chance = || json!({"type":"number","minimum":0,"maximum":1});
    let label = |kinds: &[&str]| json!({"anyOf":kinds.iter().map(|kind| json!({"type":kind})).collect::<Vec<_>>()});
    let question = |kind: &str, field: &str, needed: bool, own: Value| {
        let mut all = vec!["type", "name", "instructions"];
        all.extend(needed.then_some(field));
        shape(
            &all,
            json!({"type":only(kind),"name":text(),"instructions":text(),field:own}),
        )
    };
    let list = |own: Value| json!({"type":"array","minItems":1,"items":own});
    let input = shape(
        &["input", "questions"],
        json!({
            "input":{"anyOf":[text(),
                    {"type":"array","minItems":1,"items":{"anyOf":[
                        shape(&["type","text"],json!({"type":only("text"),"text":text()})),
                        shape(&["type","value"],json!({"type":only("json"),"value":{}}))]}},
                    {"type":"object"}],
                "description":"The content to classify: text, parts, or one JSON object."},
            "questions":{"type":"array","minItems":1,"description":"Unique names; answers are keyed by name.","items":{"anyOf":[
                question("predicate","criteria",false,shape(&[],json!({"true":text(),"false":text()}))),
                question("choice","choices",true,list(shape(&["value"],json!({"value":label(&["string","boolean","number"]),"description":text()})))),
                question("score","levels",true,list(shape(&["label"],json!({"label":text(),"description":text()})))),
            ]}},
            "model":{"type":"string","description":"Omit unless the user names a decision model (\"providerID/modelID\")."}}),
    );
    let array = |own: Value| json!({"type":"array","items":own});
    let output = json!({"type":"object","additionalProperties":{"anyOf":[
        shape(&["type","probability"],json!({"type":only("predicate"),"probability":chance()})),
        shape(&["type","choice","probabilities","confidence"],json!({"type":only("choice"),"choice":label(&["string","boolean"]),
            "probabilities":array(shape(&["value","probability"],json!({"value":label(&["string","boolean"]),"probability":chance()}))),"confidence":chance()})),
        shape(&["type","score","probabilities","confidence"],json!({"type":only("score"),"score":{"type":"number"},
            "probabilities":array(shape(&["value","label","probability"],json!({"value":{"type":"integer"},"label":text(),"probability":chance()}))),"confidence":chance()})),
        shape(&["type","reason"],json!({"type":only("error"),"reason":text(),"message":text()})),
    ]}});
    (description.join("\n"), input, output)
}

#[derive(Deserialize)]
struct Input {
    input: Value,
    questions: Vec<Value>,
    model: Option<String>,
}

fn part(value: &Value) -> Option<DecisionPart> {
    match value["type"].as_str()? {
        "text" => value["text"].as_str().map(DecisionPart::text),
        "json" => value.get("value").cloned().map(DecisionPart::json),
        _ => None,
    }
}

/// An array is always parts. Another object is one part if it reads as one, else what to classify.
fn parts(input: Value) -> Result<Vec<DecisionPart>, String> {
    match input {
        Value::String(text) => Ok(vec![DecisionPart::text(text)]),
        Value::Array(list) if !list.is_empty() => {
            let all = list.iter().map(part).collect::<Option<Vec<_>>>();
            all.ok_or_else(|| PARTS.into())
        }
        Value::Object(_) => {
            let own = part(&input);
            Ok(vec![own.unwrap_or_else(|| DecisionPart::json(input))])
        }
        _ => Err(PARTS.into()),
    }
}

fn question(mut value: Value) -> Result<DecisionQuestion, String> {
    let empty = |key: &str| value[key].as_array().is_some_and(Vec::is_empty);
    if empty("choices") || empty("levels") {
        return Err("A question needs at least one option".into());
    }
    // A number, as in a rating from 1 to 5, is sent as text.
    let choices = value.get_mut("choices").and_then(Value::as_array_mut);
    for choice in choices.into_iter().flatten() {
        if let Some(own) = choice.get_mut("value").filter(|own| own.is_number()) {
            *own = own.to_string().into();
        }
    }
    DecisionQuestion::deserialize(value).map_err(|_| QUESTION.into())
}

/// Two decimals at most.
fn short(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// One line per answer, with the other options only when they are close: `area: payments 0.94 (ui 0.31)`.
fn line(answer: &DecisionAnswer) -> String {
    let name = answer.name();
    let (given, sure, options) = match answer {
        DecisionAnswer::Predicate { probability, .. } => {
            let sure = probability.max(1.0 - probability);
            return format!("{name}: {} {}", *probability >= 0.5, short(sure));
        }
        DecisionAnswer::Choice {
            choice,
            probabilities,
            confidence,
            ..
        } => {
            let all = probabilities.iter();
            let all = all.map(|own| (own.value.as_key().into_owned(), own.probability));
            (
                choice.as_key().into_owned(),
                *confidence,
                all.collect::<Vec<_>>(),
            )
        }
        DecisionAnswer::Score {
            score,
            probabilities,
            confidence,
            ..
        } => {
            let all = probabilities.iter();
            let all = all.map(|own| (own.label.clone(), own.probability));
            (score.to_string(), *confidence, all.collect())
        }
        other => {
            let own = json!(other);
            let more = own["message"].as_str().map(|text| format!(": {text}"));
            let reason = own["reason"].as_str().unwrap_or("unknown");
            return format!("{name}: error {reason}{}", more.unwrap_or_default());
        }
    };
    let mut best = None::<usize>;
    for (at, own) in options.iter().enumerate() {
        if best.is_none_or(|best| own.1 > options[best].1) {
            best = Some(at);
        }
    }
    let mut close = options.iter().enumerate();
    let mut close = close
        .by_ref()
        .filter(|(at, own)| Some(*at) != best && own.1 >= 0.1)
        .map(|(_, own)| own)
        .collect::<Vec<_>>();
    close.sort_by(|one, other| other.1.total_cmp(&one.1));
    let close = close
        .iter()
        .map(|own| format!("{} {}", own.0, short(own.1)));
    let close = close.collect::<Vec<_>>().join(", ");
    let (top, sure) = best.map_or((given, sure), |at| options[at].clone());
    let rest = if close.is_empty() {
        close
    } else {
        format!(" ({close})")
    };
    format!("{name}: {top} {}{rest}", short(sure))
}

pub async fn run(host: &Shared, sid: &str, call: &Call) -> Result<Given, Halt> {
    let refused = |reason: String| Halt::Refused(reason);
    let input = Input::deserialize(&call.input)
        .map_err(|error| refused(format!("Invalid tool input: {error}")))?;
    let parts = parts(input.input).map_err(refused)?;
    let questions = input.questions.into_iter().map(question);
    let questions = questions.collect::<Result<Vec<_>, _>>().map_err(refused)?;
    let model = input.model.as_deref().filter(|own| !own.is_empty());
    let chosen = choose(host, sid, Kind::Decision, model, false).await;
    let (maker, _) = chosen.map_err(refused)?;
    let failed = |reason: String| Halt::Refused(format!("Unable to classify: {reason}"));
    let _slot = host
        .models
        .slots
        .acquire()
        .await
        .map_err(|_| unavailable())?;
    let reach = maker.reach(host, sid, PATIENCE).await.map_err(failed)?;
    let mut before = Reconnect::default();
    let response = loop {
        let request = DecisionRequest::new(reach.model.clone(), parts.clone(), questions.clone());
        match reach.client.decide(request.http(reach.http.clone())).await {
            Ok(response) => break response,
            Err(error) => again(error, &reach.key, &mut before)
                .await
                .map_err(failed)?,
        }
    };
    let mut value = json!({});
    for answer in &response.answers {
        let mut own = json!(answer);
        if let Some(fields) = own.as_object_mut() {
            fields.remove("name");
        }
        value[answer.name()] = own;
    }
    let mut metadata = json!({"model":maker.reference()});
    let usage = response
        .usage
        .as_ref()
        .map(|own| json!(own))
        .unwrap_or_default();
    if usage["cost"]["source"] == "provider" {
        metadata["cost"] = usage["cost"]["usd"].clone();
    }
    if !usage["inputTokens"].is_null() || !usage["outputTokens"].is_null() {
        metadata["tokens"] = json!({"input":usage["inputTokens"],"output":usage["outputTokens"]});
    }
    let lines = response.answers.iter().map(line).collect::<Vec<_>>();
    Ok(Given {
        text: lines.join("\n"),
        value,
        metadata,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_classified_is_read_as_it_was_meant() {
        assert_eq!(parts(json!("a")).unwrap(), [DecisionPart::text("a")]);
        let own = json!({"type":"bug","text":"a"});
        assert_eq!(parts(own.clone()).unwrap(), [DecisionPart::json(own)]);
        let given = parts(json!([{"type":"text","text":"a"},{"type":"json","value":1}]));
        assert_eq!(given.unwrap().len(), 2);
        assert!(parts(json!([])).is_err() && parts(json!([{"a":1}])).is_err());
        let rating =
            json!({"type":"choice","name":"stars","instructions":"","choices":[{"value":5}]});
        let DecisionQuestion::Choice { choices, .. } = question(rating).unwrap() else {
            panic!("expected a choice")
        };
        assert_eq!(choices[0].value.as_key(), "5");
        assert_eq!(question(json!({"type":"other"})).unwrap_err(), QUESTION);
    }

    #[test]
    fn answers_are_told_in_a_line() {
        let answer = |own: Value| line(&DecisionAnswer::deserialize(own).unwrap());
        assert_eq!(
            answer(json!({"type":"predicate","name":"bug","probability":0.125})),
            "bug: false 0.88"
        );
        assert_eq!(
            answer(
                json!({"type":"choice","name":"area","choice":"ui","confidence":0.5,"probabilities":[
                {"value":"ui","probability":0.31},{"value":"payments","probability":0.6},{"value":"docs","probability":0.09}]})
            ),
            "area: payments 0.6 (ui 0.31)"
        );
        assert_eq!(
            answer(
                json!({"type":"score","name":"tone","score":2,"confidence":0.7,"probabilities":[]})
            ),
            "tone: 2 0.7"
        );
        assert_eq!(
            answer(json!({"type":"error","name":"tone","reason":"refusal"})),
            "tone: error refusal"
        );
    }
}
