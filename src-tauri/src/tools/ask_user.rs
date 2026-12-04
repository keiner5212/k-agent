use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::oneshot;

use super::{
    toon_doc, Tool, ToolContext, ToolDisplay, ToolOutcome, ToolSpec, ToonValue, TOOL_KIND_CONTEXT,
};
use crate::chat::ChatChunk;

pub const NAME: &str = "ask_user";

const DESCRIPTION: &str = "Ask the user when any part of the request is unclear or you would otherwise assume it. Do not guess. 1 to 4 questions. Blocks until they answer. Put the option you would have assumed first. Free text is on unless allowFreeText is false.";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskUserOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskUserQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<AskUserOption>,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default = "default_allow_free_text")]
    pub allow_free_text: bool,
}

fn default_allow_free_text() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskUserAnswerEntry {
    pub question_id: String,
    #[serde(default)]
    pub selected: Vec<String>,
    #[serde(default)]
    pub free_text: String,
    #[serde(default)]
    pub skipped: bool,
}

pub type AskUserAnswer = Vec<AskUserAnswerEntry>;

/// A question the model asked, or a permission the app asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AskKind {
    Question,
    ToolPermission,
}

struct PendingAsk {
    sender: oneshot::Sender<AskUserAnswer>,
    kind: AskKind,
    session_id: Option<String>,
}

#[derive(Default)]
pub struct AskUserRegistry {
    pending: Mutex<HashMap<String, PendingAsk>>,
}

impl AskUserRegistry {
    pub fn insert(
        &self,
        key: String,
        sender: oneshot::Sender<AskUserAnswer>,
        kind: AskKind,
        session_id: Option<String>,
    ) {
        if let Ok(mut map) = self.pending.lock() {
            map.insert(
                key,
                PendingAsk {
                    sender,
                    kind,
                    session_id,
                },
            );
        }
    }

    pub fn complete(&self, key: &str, answer: AskUserAnswer) -> bool {
        let Ok(mut map) = self.pending.lock() else {
            return false;
        };
        match map.remove(key) {
            Some(pending) => {
                if pending.kind == AskKind::ToolPermission {
                    let allow_all = answer.iter().any(|entry| {
                        entry.question_id == super::TOOL_PERMISSION_QUESTION_ID
                            && !entry.skipped
                            && entry
                                .selected
                                .iter()
                                .any(|label| label == super::ALLOW_ALL_TOOLS_LABEL)
                    });
                    if allow_all {
                        if let Some(session_id) = pending.session_id.as_deref() {
                            super::apply_chat_allow_all(session_id, true);
                        }
                    }
                }
                let _ = pending.sender.send(answer);
                true
            }
            None => false,
        }
    }

    pub fn cancel(&self, key: &str) -> bool {
        let Ok(mut map) = self.pending.lock() else {
            return false;
        };
        match map.remove(key) {
            Some(pending) => {
                let _ = pending.sender.send(Vec::new());
                true
            }
            None => false,
        }
    }

    pub fn drain(&self) {
        let Ok(mut map) = self.pending.lock() else {
            return;
        };
        for (_, pending) in map.drain() {
            let _ = pending.sender.send(Vec::new());
        }
    }

    /// Drop a question whose wait is already gone.
    pub fn forget(&self, key: &str) {
        if let Ok(mut map) = self.pending.lock() {
            map.remove(key);
        }
    }
}

/// Removes the pending question when the waiting turn is dropped.
struct PendingAskGuard {
    registry: Arc<AskUserRegistry>,
    key: String,
}

impl Drop for PendingAskGuard {
    fn drop(&mut self) {
        self.registry.forget(&self.key);
    }
}

static ASK_USER_REGISTRY: OnceLock<Arc<AskUserRegistry>> = OnceLock::new();

pub fn ask_user_registry() -> Arc<AskUserRegistry> {
    ASK_USER_REGISTRY
        .get_or_init(|| Arc::new(AskUserRegistry::default()))
        .clone()
}

pub struct AskUserTool;

impl Tool for AskUserTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: NAME,
            description: DESCRIPTION,
            parameters: json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string", "description": "Stable id used in answers." },
                                "header": { "type": "string", "description": "Short tab label (1-4 words)." },
                                "question": { "type": "string", "description": "Full question text." },
                                "options": {
                                    "type": "array",
                                    "minItems": 2,
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": { "type": "string" },
                                            "description": { "type": "string" },
                                            "preview": { "type": "string" }
                                        },
                                        "required": ["label"]
                                    }
                                },
                                "multiSelect": { "type": "boolean", "description": "Allow multiple option selection (default false)." },
                                "allowFreeText": { "type": "boolean", "description": "Show a free-text input next to the options (default true)." }
                            },
                            "required": ["id", "header", "question", "options"]
                        }
                    }
                },
                "required": ["questions"]
            }),
        }
    }

    fn execute(&self, args: &Value, ctx: &ToolContext<'_>) -> ToolOutcome {
        let _ = ctx;
        match parse_questions(args) {
            Ok(_) => super::context_error(None, "ask_user must run on the async dispatch path."),
            Err(message) => super::context_error(None, &message),
        }
    }
}

pub async fn execute_async(arguments: &str, ctx: &ToolContext<'_>) -> ToolOutcome {
    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let questions = match parse_questions(&args) {
        Ok(value) => value,
        Err(message) => return super::context_error(None, &message),
    };
    let call_id = ctx.call_id.clone();
    let answer = ask_user_wait(
        ctx,
        &call_id,
        &questions,
        arguments,
        &ctx.thought_signature,
        AskKind::Question,
    )
    .await;
    let text = format_answer(&questions, &answer);
    ToolOutcome {
        text,
        display: ToolDisplay {
            kind: TOOL_KIND_CONTEXT.to_string(),
            status: Some(if answer.is_empty() {
                "cancelled".into()
            } else {
                "ok".into()
            }),
            ..ToolDisplay::default()
        },
        snapshot: None,
        image_png: None,
        file: None,
    }
}

pub async fn ask_user_wait(
    ctx: &ToolContext<'_>,
    call_id: &str,
    questions: &[AskUserQuestion],
    arguments: &str,
    thought_signature: &str,
    kind: AskKind,
) -> AskUserAnswer {
    let (tx, rx) = oneshot::channel::<AskUserAnswer>();
    let registry = ask_user_registry();
    registry.insert(call_id.to_string(), tx, kind, ctx.session_id.clone());
    let _guard = PendingAskGuard {
        registry: registry.clone(),
        key: call_id.to_string(),
    };

    let payload = json!({
        "callId": call_id,
        "questions": questions,
        "arguments": arguments,
        "thoughtSignature": thought_signature,
    });
    let delivered = match ctx.question_chunk.or(ctx.on_chunk) {
        Some(channel) => channel
            .send(ChatChunk {
                kind: "question".to_string(),
                text: payload.to_string(),
            })
            .is_ok(),
        None => false,
    };
    if !delivered {
        // Nobody can answer a question that never reached the chat.
        ask_user_registry().cancel(call_id);
        return Vec::new();
    }

    // The question waits for the user as long as it takes. The chat cancels it
    // when the user answers, when the turn is cancelled, or when the question
    // never reached the chat.
    rx.await.unwrap_or_default()
}

fn parse_questions(args: &Value) -> Result<Vec<AskUserQuestion>, String> {
    let Some(value) = args.get("questions").and_then(Value::as_array) else {
        return Err("ask_user tool requires a `questions` array.".into());
    };
    if value.is_empty() {
        return Err("ask_user `questions` must contain at least one item.".into());
    }
    if value.len() > 4 {
        return Err("ask_user `questions` can hold at most 4 items.".into());
    }
    let parsed: Vec<AskUserQuestion> = serde_json::from_value(Value::Array(value.clone()))
        .map_err(|error| format!("ask_user failed to parse `questions`: {error}"))?;
    if parsed.iter().any(|question| question.options.len() < 2) {
        return Err("ask_user every question needs at least two options.".into());
    }
    Ok(parsed)
}

fn format_answer(questions: &[AskUserQuestion], answer: &[AskUserAnswerEntry]) -> String {
    if answer.is_empty() {
        return toon_doc(&[("status", ToonValue::Str("cancelled"))]);
    }
    let mut fields: Vec<(&str, ToonValue<'_>)> = Vec::new();
    fields.push(("status", ToonValue::Str("ok")));
    let mut summary = String::new();
    for (idx, question) in questions.iter().enumerate() {
        let entry = answer.iter().find(|entry| entry.question_id == question.id);
        let line = match entry {
            Some(entry) => {
                let labels: Vec<String> = entry
                    .selected
                    .iter()
                    .filter_map(|sel| {
                        question
                            .options
                            .iter()
                            .find(|opt| opt.label == *sel)
                            .map(|opt| opt.label.clone())
                    })
                    .collect();
                let mut pieces = Vec::new();
                if !labels.is_empty() {
                    pieces.push(labels.join(", "));
                }
                if !entry.free_text.trim().is_empty() {
                    pieces.push(format!("free-text: {}", entry.free_text.trim()));
                }
                if pieces.is_empty() {
                    pieces.push("(no selection)".to_string());
                }
                format!("- {}: {}", question.header, pieces.join(" | "))
            }
            None => format!("- {}: (skipped)", question.header),
        };
        if idx > 0 {
            summary.push('\n');
        }
        summary.push_str(&line);
    }
    fields.push(("answers", ToonValue::Block(&summary)));
    toon_doc(&fields)
}

#[tauri::command]
pub fn submit_ask_user_answer(
    call_id: String,
    answers: Vec<AskUserAnswerEntry>,
) -> Result<bool, String> {
    let delivered = ask_user_registry().complete(&call_id, answers);
    if !delivered {
        return Err(format!("ask_user call `{call_id}` was not pending."));
    }
    Ok(true)
}

#[tauri::command]
pub fn cancel_ask_user_answer(call_id: String) -> Result<bool, String> {
    Ok(ask_user_registry().cancel(&call_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_questions_errors() {
        let dir = std::env::temp_dir();
        let ctx = crate::tools::ToolContext::for_test(dir, 1);
        let outcome = execute_async("{}", &ctx).await;
        assert_eq!(outcome.display.status.as_deref(), Some("error"));
        assert!(outcome.text.contains("questions"));
    }

    #[test]
    fn submit_without_pending_errors() {
        let err = submit_ask_user_answer("missing".into(), Vec::new()).unwrap_err();
        assert!(err.contains("not pending"));
    }
}
