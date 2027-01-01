//! The model supplies labels, but only a live terminal can supply an answer.
//! This exchange is separate from the boolean permission channel for tools.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

const MAX_QUESTIONS: usize = 8;
const MAX_OPTIONS: usize = 9;

pub fn schema() -> Value {
    json!({
        "type":"function",
        "function":{
            "name":"ask_user",
            "description":"Ask the user to resolve a decision. Provide concise, distinct options. Mark a recommended option when useful. The UI always adds custom input. Never request secrets or tool permissions.",
            "parameters":{
                "type":"object", "additionalProperties":false, "required":["questions"],
                "properties":{
                    "questions":{
                        "type":"array","minItems":1,"maxItems":MAX_QUESTIONS,
                        "items":{
                            "type":"object","additionalProperties":false,
                            "required":["question","options"],
                            "properties":{
                                "question":{"type":"string","minLength":1,"maxLength":512},
                                "multiple":{"type":"boolean","description":"Allow several choices. Defaults to false."},
                                "options":{
                                    "type":"array","minItems":1,"maxItems":MAX_OPTIONS,
                                    "items":{
                                        "type":"object","additionalProperties":false,"required":["label"],
                                        "properties":{
                                            "label":{"type":"string","minLength":1,"maxLength":96},
                                            "description":{"type":"string","maxLength":256},
                                            "recommended":{"type":"boolean"}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    questions: Vec<Question>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub question: String,
    #[serde(default)]
    pub multiple: bool,
    pub options: Vec<Choice>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub recommended: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Answer {
    pub question: String,
    pub selected: Vec<String>,
}

pub struct Prompt {
    pub questions: Vec<Question>,
    pub reply: oneshot::Sender<Vec<Answer>>,
}

// Normalize once so the displayed labels, saved transcript and tool result agree.
fn clean(text: &str, max: usize) -> Result<String> {
    ensure!(
        text.chars().count() <= max,
        "Question text exceeds {max} characters"
    );
    Ok(crate::display_text(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" "))
}

pub fn parse(arguments: &str) -> Result<Vec<Question>> {
    let Request { mut questions } =
        serde_json::from_str(arguments).context("Invalid ask_user arguments")?;
    ensure!(
        (1..=MAX_QUESTIONS).contains(&questions.len()),
        "Provide 1 to {MAX_QUESTIONS} questions"
    );
    for q in &mut questions {
        q.question = clean(&q.question, 512)?;
        ensure!(!q.question.is_empty(), "Missing question text");
        ensure!(
            (1..=MAX_OPTIONS).contains(&q.options.len()),
            "Provide 1 to {MAX_OPTIONS} options"
        );
        let mut labels = std::collections::HashSet::new();
        for option in &mut q.options {
            option.label = clean(&option.label, 96)?;
            option.description = clean(&option.description, 256)?;
            ensure!(
                !option.label.is_empty() && labels.insert(option.label.to_lowercase()),
                "Option labels must be nonempty and distinct"
            );
        }
    }
    Ok(questions)
}
