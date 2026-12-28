//! The tool that lets the model ask the user. Behaves as `packages/core/src/tool/plugin/question.ts`.
use super::{
    Failure, Shared,
    access::Wanted,
    builtin::{Halt, approve},
    failure,
    forms::{self, Outcome},
    interactive::{Call, skipped},
    unavailable,
};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

pub const NAME: &str = "question";
/// Marks an execution the user ended by closing a question.
pub const DISMISSED: &str = "QuestionDismissed";
/// What the model reads when the user writes a message of their own instead of answering.
pub const REPLACED: &str =
    "The user dismissed this question and sent a message instead. Read it and go on from there.";
const ABOUT: &str = r#"Ask the user one or more questions and wait for the answers. The user sees a form with selectable options and a text field.

Always use this tool when you need the user to choose, confirm or clarify something before you can continue, including at the end of your work. Never write the options (such as A, B or C) in your reply and wait for the user to type one: they can't select them there. What the user needs to know to choose goes in "question", as Markdown, before the question itself and separated from it by an empty line: the app shows that explanation in the conversation and keeps only the last paragraph, the question, in the form with its options. Do not count on text written before the call: the user may not see it.

Don't use it for decisions you can make yourself, or for optional next steps that block nothing.

Usage notes:
- Ask everything you need in one call, with one entry per question
- Write the questions and options in the language you use with the user
- A "Type your own answer" option is added automatically; don't include a separate option for free form answers
- Set `multiple: true` to allow selecting more than one option
- If you recommend a specific option, make that the first option in the list and add "(Recommended)", in the user's language, at the end of the label"#;

#[derive(Deserialize)]
struct Input {
    questions: Vec<Question>,
}

#[derive(Deserialize)]
struct Question {
    question: String,
    header: String,
    options: Vec<Choice>,
    #[serde(default)]
    multiple: bool,
}

#[derive(Deserialize)]
struct Choice {
    label: String,
    description: String,
}

pub fn definition() -> Value {
    let text = |about: &str| json!({"type":"string","description":about});
    let choice = json!({"type":"object","required":["label","description"],"additionalProperties":false,"properties":{
        "label":text("Display text (1-5 words, concise)"),
        "description":text("Explanation of choice")}});
    let question = json!({"type":"object","required":["question","header","options"],"additionalProperties":false,"properties":{
        "question":text("What explains the choice if needed, an empty line, then the question in one or two sentences"),
        "header":text("Very short label (max 30 chars)"),
        "options":{"type":"array","description":"Available choices","items":choice},
        "multiple":{"type":"boolean","description":"Allow selecting multiple choices"}}});
    json!({"type":"function","function":{"name":NAME,"description":ABOUT,"parameters":{
        "type":"object","required":["questions"],"additionalProperties":false,"properties":{
            "questions":{"type":"array","minItems":1,"description":"Questions to ask","items":question}}}}})
}

/// The recorded state of a call. An error ends the execution.
pub async fn execute(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Failure> {
    match run(host, sid, mid, call).await {
        Ok(state) => Ok(state),
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

async fn run(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Halt> {
    let input = Input::deserialize(&call.input)
        .map_err(|error| Halt::Refused(format!("Invalid tool input: {error}")))?;
    let questions = input.questions;
    if questions.is_empty() {
        let reason = "Invalid tool input: ask at least one question";
        return Err(Halt::Refused(reason.into()));
    }
    let wanted = Wanted {
        action: NAME,
        resources: &["*".to_owned()],
        save: &[],
        metadata: &json!({}),
    };
    approve(host, sid, mid, call, &wanted).await?;
    let fields = questions.iter().enumerate().map(|(index, question)| {
        let options = question.options.iter();
        let options = options
            .map(|own| json!({"value":own.label,"label":own.label,"description":own.description}));
        json!({"key":format!("q{index}"),"title":question.header,"description":question.question,
            "type":if question.multiple { "multiselect" } else { "string" },
            "options":options.collect::<Vec<_>>(),"custom":true})
    });
    let fields = fields.collect::<Vec<_>>();
    let about = json!({"kind":NAME,"tool":{"messageID":mid,"id":call.id}});
    let id = forms::fresh()?;
    let asked = host.forms.ask(id, sid, "Questions", &about, &fields).await;
    let answer = match asked.map_err(|_| unavailable())? {
        Outcome::Answered(answer) => answer,
        // A client that cannot ask says why, and the model goes on.
        Outcome::Cancelled(Some(reason)) => return Err(Halt::Refused(reason)),
        Outcome::Cancelled(None) => {
            let text = "The user dismissed this question";
            return Err(failure(StatusCode::FORBIDDEN, DISMISSED, text).into());
        }
    };
    let answers = (0..questions.len()).map(|index| match &answer.get(&format!("q{index}")) {
        None => json!([]),
        Some(Value::Array(items)) => json!(items),
        Some(value) => json!([value]),
    });
    let answers = answers.collect::<Vec<_>>();
    let said = questions.iter().zip(&answers).map(|(question, answer)| {
        let texts = answer.as_array().into_iter().flatten();
        let texts = texts.filter_map(Value::as_str).collect::<Vec<_>>();
        let shown = match texts.as_slice() {
            [] => "Unanswered".into(),
            texts => texts.join(", "),
        };
        format!("\"{}\"=\"{shown}\"", question.question)
    });
    let text = format!(
        "User has answered your questions: {}. You can now continue with the user's answers in mind.",
        said.collect::<Vec<_>>().join(", ")
    );
    Ok(
        json!({"status":"completed","input":call.input,"metadata":{"answers":answers},
        "content":[{"type":"text","text":text}]}),
    )
}
