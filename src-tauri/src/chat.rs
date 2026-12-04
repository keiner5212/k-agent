use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::AppHandle;
use thiserror::Error;

use crate::attachments::ChatAttachment;
use crate::providers::{
    attach_auth, bind_session_headers, load_all, ModelInfo, Provider, ProviderError, ProviderKind,
};
use crate::tools::{self, ModelToolCall, ToolContext, ToolDisplay};

const CHAT_HTTP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const RESPONSE_ATTEMPTS: u32 = 3;
const RETRY_BACKOFF_MS: u64 = 400;
const DEFAULT_TEMPERATURE: f64 = 1.0;
const DEFAULT_TOP_P: f64 = 0.95;
const DEFAULT_MAX_OUTPUT: u64 = 8192;
const OUTPUT_TOKEN_MAX: u64 = 32_000;
const TITLE_MAX_OUTPUT: u64 = 64;
const PROMPT_IMPROVE_MAX_OUTPUT: u64 = 4096;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatToolCallTurn {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatToolResultTurn {
    pub call_id: String,
    pub name: String,
    pub content: String,
    #[serde(default)]
    pub image_data: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurn {
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub reasoning: Option<String>,
    #[serde(default)]
    pub reasoning_signature: Option<String>,
    #[serde(default)]
    pub attachments: Vec<ChatAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ChatToolCallTurn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_result: Option<ChatToolResultTurn>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendChatInput {
    pub provider_id: String,
    pub model_id: String,
    #[serde(default)]
    pub messages: Vec<ChatTurn>,
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub request: crate::request_profile::ChatRequestOptions,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub tool_names: Vec<String>,
    #[serde(default)]
    pub worker_cores: Option<u32>,
    #[serde(default)]
    pub allowed_commands: Vec<String>,
    #[serde(default)]
    pub blocked_commands: Vec<String>,
    #[serde(default)]
    pub shell_program: String,
    #[serde(default)]
    pub outside_workspace_allowed: bool,
    #[serde(default)]
    pub resume_confirmed: bool,
    #[serde(default)]
    pub agent_personalities: HashMap<String, String>,
    #[serde(default = "default_summarize_percent")]
    pub context_summarize_percent: u8,
    #[serde(default)]
    pub summary_provider_id: Option<String>,
    #[serde(default)]
    pub summary_model_id: Option<String>,
}

fn default_summarize_percent() -> u8 {
    80
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedToolCall {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
    #[serde(default)]
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<ToolDisplay>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolRoundTrace {
    #[serde(default)]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning_signature: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(default)]
    pub calls: Vec<PersistedToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendChatResult {
    pub content: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning_signature: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_rounds: Vec<ToolRoundTrace>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub checkpoint_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<crate::sessions::FileTouch>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatChunk {
    pub kind: String,
    pub text: String,
}

struct ChatOutput {
    content: String,
    reasoning: String,
    reasoning_signature: String,
    tool_calls: Vec<ModelToolCall>,
}

struct SentMessage {
    content: String,
    reasoning: String,
    reasoning_signature: String,
    tool_rounds: Vec<ToolRoundTrace>,
    checkpoint_id: String,
    files: Vec<crate::sessions::FileTouch>,
}

#[derive(Clone)]
struct ToolResultTurn {
    call_id: String,
    name: String,
    content: String,
    image_png: Option<Vec<u8>>,
    file_name: Option<String>,
    file_mime: Option<String>,
    file_bytes: Option<Vec<u8>>,
}

#[derive(Clone)]
struct Turn {
    assistant: bool,
    content: String,
    reasoning: String,
    reasoning_signature: String,
    attachments: Vec<ChatAttachment>,
    tool_calls: Vec<ModelToolCall>,
    tool_result: Option<ToolResultTurn>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatConfigLog {
    provider_id: String,
    provider_name: String,
    provider_kind: ProviderKind,
    base_url: String,
    model_id: String,
    effort: Option<String>,
    temperature: f64,
    max_output_tokens: u64,
    reasoning: bool,
    has_system: bool,
    has_api_key: bool,
    message: String,
}

struct ChatCall<'a> {
    model: &'a ModelInfo,
    turns: &'a [Turn],
    system: Option<&'a str>,
    effort: Option<&'a str>,
    max_output: u64,
    enable_reasoning: bool,
    plan: &'a crate::request_profile::WirePlan,
    tool_names: &'a [String],
    mcp_tools: &'a [crate::mcp_client::BoundMcpTool],
    parallelism: usize,
    allowed_commands: &'a [String],
    blocked_commands: &'a [String],
    shell_program: &'a str,
    nested: Option<tools::NestedScope>,
    question_chunk: Option<&'a tauri::ipc::Channel<ChatChunk>>,
    agent_personalities: Arc<HashMap<String, String>>,
    child_session_id: Option<String>,
    cancel_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
}

fn personality_map(raw: HashMap<String, String>) -> Arc<HashMap<String, String>> {
    let mut out = HashMap::new();
    for (key, value) in raw {
        let name = key.trim().to_ascii_lowercase();
        let text = value.trim().to_string();
        if name.is_empty() || text.is_empty() {
            continue;
        }
        out.insert(name, text);
    }
    Arc::new(out)
}

fn no_personalities() -> Arc<HashMap<String, String>> {
    Arc::new(HashMap::new())
}

fn tool_parallelism(worker_cores: Option<u32>) -> usize {
    worker_cores
        .unwrap_or(1)
        .clamp(1, tools::GLOB_MAX_PARALLELISM as u32) as usize
}

fn tools_enabled(call: &ChatCall<'_>) -> bool {
    !call.tool_names.is_empty() || !call.mcp_tools.is_empty()
}

fn response_streams(
    call: &ChatCall<'_>,
    on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>,
) -> bool {
    on_chunk.is_some() || call.child_session_id.is_some()
}

#[derive(Debug, Error)]
pub enum ChatError {
    #[error("provider error: {0}")]
    Provider(String),
    #[error("message must not be empty")]
    EmptyMessage,
    #[error("provider with id {0} not found")]
    ProviderNotFound(String),
    #[error("http error: {0}")]
    Http(String),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("api responded with status {status}: {body}")]
    ApiStatus { status: u16, body: String },
    #[error("empty model response")]
    EmptyResponse,
    #[error("response interrupted: {0}")]
    StreamInterrupted(String),
    #[error("interrupted by user")]
    Cancelled,
    #[error("catalog update failed: {0}")]
    Catalog(String),
}

impl Serialize for ChatError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::serialize_error(self, serializer)
    }
}

impl From<ProviderError> for ChatError {
    fn from(error: ProviderError) -> Self {
        Self::Provider(error.to_string())
    }
}

fn chat_http_client() -> Result<reqwest::Client, ChatError> {
    reqwest::Client::builder()
        .timeout(CHAT_HTTP_TIMEOUT)
        .user_agent(concat!("k-agent/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| ChatError::Http(e.to_string()))
}

fn stream_http_client() -> Result<reqwest::Client, ChatError> {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(120))
        .user_agent(concat!("k-agent/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| ChatError::Http(e.to_string()))
}

fn token_field_error(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("max_tokens")
        || lower.contains("max_completion_tokens")
        || lower.contains("unsupported value") && lower.contains("temperature")
        || lower.contains("unsupported parameter") && lower.contains("temperature")
}

fn openai_tool_list(call: &ChatCall<'_>) -> serde_json::Value {
    let mut tools = match tools::openai_tools_for(call.tool_names) {
        serde_json::Value::Array(items) => items,
        _ => Vec::new(),
    };
    for item in call.mcp_tools {
        tools.push(json!({
            "type": "function",
            "function": {
                "name": item.wire_name,
                "description": item.description,
                "parameters": item.parameters,
                "strict": false,
            }
        }));
    }
    json!(tools)
}

fn anthropic_tool_list(call: &ChatCall<'_>) -> serde_json::Value {
    let mut tools = match tools::anthropic_tools_for(call.tool_names) {
        serde_json::Value::Array(items) => items,
        _ => Vec::new(),
    };
    for item in call.mcp_tools {
        tools.push(json!({
            "name": item.wire_name,
            "description": item.description,
            "input_schema": item.parameters,
        }));
    }
    json!(tools)
}

fn gemini_tool_list(call: &ChatCall<'_>) -> serde_json::Value {
    let mut declarations = match tools::gemini_tools_for(call.tool_names) {
        serde_json::Value::Array(mut groups) => groups
            .first_mut()
            .and_then(|group| group.get_mut("functionDeclarations"))
            .and_then(|value| value.as_array_mut())
            .map(std::mem::take)
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    for item in call.mcp_tools {
        declarations.push(json!({
            "name": item.wire_name,
            "description": item.description,
            "parameters": tools::sanitize_gemini_schema(&item.parameters),
        }));
    }
    json!([{ "functionDeclarations": declarations }])
}

fn thought_sig(value: Option<&str>) -> String {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or("")
        .to_string()
}

fn nonempty_text(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn last_user_text(turns: &[Turn]) -> &str {
    turns
        .iter()
        .rev()
        .find(|turn| !turn.assistant)
        .map(|turn| turn.content.as_str())
        .unwrap_or("")
}

fn last_user_has_input(turns: &[Turn]) -> bool {
    turns.iter().rev().any(|turn| {
        !turn.assistant && (!turn.content.trim().is_empty() || !turn.attachments.is_empty())
    })
}

fn user_turn(content: String) -> Turn {
    Turn {
        assistant: false,
        content,
        reasoning: String::new(),
        reasoning_signature: String::new(),
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        tool_result: None,
    }
}

// Providers sometimes return tool arguments as a JSON string. Unwrap until an object.
fn json_object_input(raw: &str) -> serde_json::Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    let mut value = match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(value) => value,
        Err(_) => return json!({}),
    };
    for _ in 0..4 {
        let Some(text) = value.as_str() else {
            break;
        };
        let inner = text.trim();
        if inner.is_empty() {
            return json!({});
        }
        match serde_json::from_str::<serde_json::Value>(inner) {
            Ok(next) => value = next,
            Err(_) => return json!({}),
        }
    }
    if value.is_object() {
        value
    } else {
        json!({})
    }
}

fn json_object_text(raw: &str) -> String {
    serde_json::to_string(&json_object_input(raw)).unwrap_or_else(|_| "{}".to_string())
}

fn json_object_text_from_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => json_object_text(text),
        other if other.is_object() => {
            serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string())
        }
        _ => "{}".to_string(),
    }
}

fn tool_arguments_json(name: &str, argument: Option<&str>, arguments: Option<&str>) -> String {
    if let Some(raw) = arguments.map(str::trim).filter(|value| !value.is_empty()) {
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(raw) {
            if parsed.is_object() {
                return serde_json::to_string(&parsed).unwrap_or_else(|_| "{}".to_string());
            }
            let object = json_object_input(raw);
            if object.as_object().is_some_and(|map| !map.is_empty()) {
                return serde_json::to_string(&object).unwrap_or_else(|_| "{}".to_string());
            }
        }
    }
    let raw = argument.unwrap_or("").trim();
    if raw.is_empty() {
        return "{}".to_string();
    }
    if name == tools::SKILL_TOOL_NAME {
        return json!({ "name": raw }).to_string();
    }
    if name == tools::READ_TOOL_NAME
        || name == tools::GLOB_TOOL_NAME
        || name == tools::CREATE_FOLDER_TOOL_NAME
        || name == tools::DELETE_TOOL_NAME
    {
        let mut map = serde_json::Map::new();
        map.insert(
            name_for_path_field(name).to_string(),
            serde_json::Value::String(raw.to_string()),
        );
        return serde_json::Value::Object(map).to_string();
    }
    "{}".to_string()
}

fn tool_call_argument(name: &str, arguments: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return String::new();
    };
    if name == tools::SKILL_TOOL_NAME {
        return value
            .get("name")
            .and_then(|item| item.as_str())
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .unwrap_or("")
            .to_string();
    }
    if name == tools::READ_TOOL_NAME
        || name == tools::WRITE_TOOL_NAME
        || name == tools::EDIT_TOOL_NAME
        || name == tools::GLOB_TOOL_NAME
        || name == tools::CREATE_FOLDER_TOOL_NAME
        || name == tools::DELETE_TOOL_NAME
    {
        let file_path = value
            .get(name_for_path_field(name))
            .and_then(|item| item.as_str())
            .map(str::trim)
            .filter(|item| !item.is_empty());
        if name == tools::EDIT_TOOL_NAME {
            let old_string = value
                .get("oldString")
                .and_then(|item| item.as_str())
                .map(str::trim)
                .filter(|item| !item.is_empty());
            return match (file_path, old_string) {
                (Some(path), Some(old)) => format!("{path} :: {old}"),
                (Some(path), None) => path.to_string(),
                _ => String::new(),
            };
        }
        return file_path.unwrap_or("").to_string();
    }
    String::new()
}

fn name_for_path_field(name: &str) -> &'static str {
    if name == tools::GLOB_TOOL_NAME || name == tools::CREATE_FOLDER_TOOL_NAME {
        "dirPath"
    } else if name == tools::DELETE_TOOL_NAME {
        "path"
    } else {
        "filePath"
    }
}

fn normalize_turns(input: &[ChatTurn], keep_trailing_tools: bool) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    for item in input {
        let assistant = item.role.eq_ignore_ascii_case("assistant");
        if !assistant && !item.role.eq_ignore_ascii_case("user") {
            continue;
        }
        if let Some(result) = &item.tool_result {
            turns.push(Turn {
                assistant: false,
                content: String::new(),
                reasoning: String::new(),
                reasoning_signature: String::new(),
                attachments: Vec::new(),
                tool_calls: Vec::new(),
                tool_result: Some(ToolResultTurn {
                    call_id: result.call_id.clone(),
                    name: result.name.clone(),
                    content: result.content.clone(),
                    image_png: decode_png(result.image_data.as_deref()),
                    file_name: None,
                    file_mime: None,
                    file_bytes: None,
                }),
            });
            continue;
        }
        if assistant && !item.tool_calls.is_empty() {
            let tool_calls = item
                .tool_calls
                .iter()
                .map(|call| {
                    let id = if call.id.is_empty() {
                        tools::new_tool_call_id()
                    } else {
                        call.id.clone()
                    };
                    ModelToolCall {
                        id,
                        name: call.name.clone(),
                        arguments: tool_arguments_json(
                            &call.name,
                            call.argument.as_deref(),
                            call.arguments.as_deref(),
                        ),
                        thought_signature: call.thought_signature.clone().unwrap_or_default(),
                    }
                })
                .collect();
            turns.push(Turn {
                assistant: true,
                content: item.content.clone(),
                reasoning: item.reasoning.clone().unwrap_or_default(),
                reasoning_signature: item.reasoning_signature.clone().unwrap_or_default(),
                attachments: item.attachments.clone(),
                tool_calls,
                tool_result: None,
            });
            continue;
        }
        let content = item.content.clone();
        let reasoning = item.reasoning.clone().unwrap_or_default();
        let reasoning_signature = item.reasoning_signature.clone().unwrap_or_default();
        let attachments = item.attachments.clone();
        if content.trim().is_empty() && reasoning.trim().is_empty() && attachments.is_empty() {
            continue;
        }
        if let Some(last) = turns.last_mut() {
            if last.assistant == assistant
                && last.tool_calls.is_empty()
                && last.tool_result.is_none()
            {
                if !last.content.is_empty() && !content.is_empty() {
                    last.content.push_str("\n\n");
                }
                last.content.push_str(&content);
                last.attachments.extend(attachments);
                if assistant && !reasoning.trim().is_empty() {
                    last.reasoning = reasoning;
                    last.reasoning_signature = reasoning_signature;
                }
                continue;
            }
        }
        turns.push(Turn {
            assistant,
            content,
            reasoning,
            reasoning_signature,
            attachments,
            tool_calls: Vec::new(),
            tool_result: None,
        });
    }
    while turns.first().is_some_and(|turn| turn.assistant) {
        turns.remove(0);
    }
    while turns
        .last()
        .is_some_and(|turn| turn.assistant && !(keep_trailing_tools && !turn.tool_calls.is_empty()))
    {
        turns.pop();
    }
    // Providers reject the next user turn when a tool call has no result (HTTP 400 / 2013).
    close_dangling_tool_calls(&mut turns, keep_trailing_tools);
    turns
}

const INTERRUPTED_TOOL_RESULT: &str = "Interrupted by user.";

fn interrupted_tool_result(call_id: &str, name: &str) -> Turn {
    Turn {
        assistant: false,
        content: String::new(),
        reasoning: String::new(),
        reasoning_signature: String::new(),
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        tool_result: Some(ToolResultTurn {
            call_id: call_id.to_string(),
            name: name.to_string(),
            content: INTERRUPTED_TOOL_RESULT.to_string(),
            image_png: None,
            file_name: None,
            file_mime: None,
            file_bytes: None,
        }),
    }
}

fn close_dangling_tool_calls(turns: &mut Vec<Turn>, keep_trailing_tools: bool) {
    let mut index = 0;
    while index < turns.len() {
        if turns[index].tool_result.is_some() {
            turns.remove(index);
            continue;
        }
        let open = turns[index].assistant && !turns[index].tool_calls.is_empty();
        if !open {
            index += 1;
            continue;
        }
        let mut found = Vec::new();
        let cursor = index + 1;
        while cursor < turns.len() && turns[cursor].tool_result.is_some() {
            found.push(turns.remove(cursor));
        }
        if keep_trailing_tools && cursor == turns.len() && found.is_empty() {
            break;
        }
        let calls = turns[index].tool_calls.clone();
        let mut paired = Vec::with_capacity(calls.len());
        for call in &calls {
            let pos = found.iter().position(|turn| {
                turn.tool_result
                    .as_ref()
                    .is_some_and(|result| result.call_id == call.id)
            });
            if let Some(pos) = pos {
                paired.push(found.remove(pos));
            } else {
                paired.push(interrupted_tool_result(&call.id, &call.name));
            }
        }
        let count = paired.len();
        for (offset, turn) in paired.into_iter().enumerate() {
            turns.insert(index + 1 + offset, turn);
        }
        index += 1 + count;
    }
}

fn turn_text(turn: &Turn) -> String {
    let mut text = turn.content.clone();
    for item in &turn.attachments {
        if item.kind != "text" && item.kind != "document" {
            continue;
        }
        let Some(extracted) = item
            .text
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push('[');
        text.push_str(&item.name);
        text.push_str("]\n");
        text.push_str(extracted);
    }
    text
}

fn media_attachments(turn: &Turn) -> impl Iterator<Item = &ChatAttachment> {
    turn.attachments.iter().filter(|item| {
        matches!(item.kind.as_str(), "image" | "pdf" | "video" | "audio") && !item.data.is_empty()
    })
}

fn openai_user_content(turn: &Turn) -> serde_json::Value {
    let text = turn_text(turn);
    let media: Vec<&ChatAttachment> = media_attachments(turn).collect();
    if media.is_empty() {
        return json!(text);
    }
    let mut parts = Vec::new();
    if !text.trim().is_empty() {
        parts.push(json!({ "type": "text", "text": text }));
    }
    for item in media {
        if item.kind == "image" {
            parts.push(json!({
                "type": "image_url",
                "image_url": {
                    "url": format!("data:{};base64,{}", item.mime, item.data),
                },
            }));
            continue;
        }
        parts.push(json!({
            "type": "file",
            "file": {
                "filename": item.name,
                "file_data": format!("data:{};base64,{}", item.mime, item.data),
            },
        }));
    }
    json!(parts)
}

fn anthropic_user_content(turn: &Turn) -> serde_json::Value {
    let text = turn_text(turn);
    let media: Vec<&ChatAttachment> = media_attachments(turn).collect();
    if media.is_empty() {
        return json!(text);
    }
    let mut parts = Vec::new();
    for item in media {
        if item.kind == "image" {
            parts.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": item.mime,
                    "data": item.data,
                },
            }));
            continue;
        }
        parts.push(json!({
            "type": "document",
            "source": {
                "type": "base64",
                "media_type": item.mime,
                "data": item.data,
            },
        }));
    }
    if !text.trim().is_empty() {
        parts.push(json!({ "type": "text", "text": text }));
    }
    json!(parts)
}

fn gemini_user_parts(turn: &Turn) -> Vec<serde_json::Value> {
    let text = turn_text(turn);
    let mut parts = Vec::new();
    for item in media_attachments(turn) {
        parts.push(json!({
            "inlineData": {
                "mimeType": item.mime,
                "data": item.data,
            },
        }));
    }
    if !text.trim().is_empty() {
        parts.push(json!({ "text": text }));
    }
    if parts.is_empty() {
        parts.push(json!({ "text": "" }));
    }
    parts
}

fn openai_assistant_message(turn: &Turn) -> serde_json::Value {
    let mut message = serde_json::Map::new();
    message.insert("role".into(), json!("assistant"));
    if turn.content.is_empty() && !turn.tool_calls.is_empty() {
        message.insert("content".into(), serde_json::Value::Null);
    } else {
        message.insert("content".into(), json!(turn.content));
    }
    if !turn.reasoning.is_empty() {
        message.insert("reasoning_content".into(), json!(turn.reasoning));
    }
    if !turn.tool_calls.is_empty() {
        let tool_calls = turn
            .tool_calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": json_object_text(&call.arguments),
                    }
                })
            })
            .collect::<Vec<_>>();
        message.insert("tool_calls".into(), json!(tool_calls));
    }
    serde_json::Value::Object(message)
}

fn decode_png(data: Option<&str>) -> Option<Vec<u8>> {
    let data = data.filter(|value| !value.is_empty())?;
    base64::engine::general_purpose::STANDARD.decode(data).ok()
}

fn png_base64(png: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(png)
}

fn openai_tool_content(result: &ToolResultTurn) -> serde_json::Value {
    let mut parts = vec![json!({ "type": "text", "text": result.content })];
    if let Some(png) = &result.image_png {
        parts.push(json!({
            "type": "image_url",
            "image_url": { "url": format!("data:image/png;base64,{}", png_base64(png)) }
        }));
    }
    if let (Some(mime), Some(bytes), Some(name)) =
        (&result.file_mime, &result.file_bytes, &result.file_name)
    {
        parts.push(json!({
            "type": "file",
            "file": {
                "filename": name,
                "file_data": format!("data:{mime};base64,{}", png_base64(bytes)),
            }
        }));
    }
    if parts.len() == 1 {
        return json!(result.content);
    }
    json!(parts)
}

fn anthropic_tool_content(result: &ToolResultTurn) -> serde_json::Value {
    let mut parts = vec![json!({ "type": "text", "text": result.content })];
    if let Some(png) = &result.image_png {
        parts.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": "image/png",
                "data": png_base64(png),
            }
        }));
    }
    if let (Some(mime), Some(bytes)) = (&result.file_mime, &result.file_bytes) {
        parts.push(json!({
            "type": "document",
            "source": {
                "type": "base64",
                "media_type": mime,
                "data": png_base64(bytes),
            }
        }));
    }
    if parts.len() == 1 {
        return json!(result.content);
    }
    json!(parts)
}

fn gemini_wire_id(id: &str) -> Option<&str> {
    let id = id.trim();
    if id.is_empty() || id.starts_with("call_") {
        None
    } else {
        Some(id)
    }
}

fn gemini_tool_result(result: &ToolResultTurn) -> serde_json::Value {
    let mut response = json!({
        "name": result.name,
        "response": { "output": result.content },
    });
    if let Some(id) = gemini_wire_id(&result.call_id) {
        response["id"] = json!(id);
    }
    let mut parts = vec![json!({ "functionResponse": response })];
    if let Some(png) = &result.image_png {
        parts.push(json!({
            "inlineData": {
                "mimeType": "image/png",
                "data": png_base64(png),
            }
        }));
    }
    if let (Some(mime), Some(bytes)) = (&result.file_mime, &result.file_bytes) {
        parts.push(json!({
            "inlineData": {
                "mimeType": mime,
                "data": png_base64(bytes),
            }
        }));
    }
    json!({ "role": "user", "parts": parts })
}

fn openai_messages(system: Option<&str>, turns: &[Turn]) -> serde_json::Value {
    let mut messages = Vec::with_capacity(turns.len() + 1);
    if let Some(system) = nonempty_text(system) {
        messages.push(json!({ "role": "system", "content": system }));
    }
    for turn in turns {
        if let Some(result) = &turn.tool_result {
            messages.push(json!({
                "role": "tool",
                "tool_call_id": result.call_id,
                "content": openai_tool_content(result),
            }));
            continue;
        }
        if turn.assistant {
            messages.push(openai_assistant_message(turn));
            continue;
        }
        messages.push(json!({ "role": "user", "content": openai_user_content(turn) }));
    }
    json!(messages)
}

fn anthropic_messages(turns: &[Turn]) -> serde_json::Value {
    let mut messages = Vec::with_capacity(turns.len());
    for turn in turns {
        if let Some(result) = &turn.tool_result {
            messages.push(json!({
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": result.call_id,
                    "content": anthropic_tool_content(result),
                }],
            }));
            continue;
        }
        if !turn.assistant {
            messages.push(json!({ "role": "user", "content": anthropic_user_content(turn) }));
            continue;
        }
        messages.push(json!({
            "role": "assistant",
            "content": anthropic_assistant_blocks(turn),
        }));
    }
    json!(messages)
}

fn anthropic_assistant_blocks(turn: &Turn) -> Vec<serde_json::Value> {
    let mut blocks = Vec::new();
    if !turn.reasoning.is_empty() {
        let mut thinking = json!({
            "type": "thinking",
            "thinking": turn.reasoning,
        });
        if !turn.reasoning_signature.is_empty() {
            thinking["signature"] = json!(turn.reasoning_signature);
        }
        blocks.push(thinking);
    }
    if !turn.content.is_empty() {
        blocks.push(json!({ "type": "text", "text": turn.content }));
    }
    for call in &turn.tool_calls {
        blocks.push(json!({
            "type": "tool_use",
            "id": call.id,
            "name": call.name,
            "input": json_object_input(&call.arguments),
        }));
    }
    if blocks.is_empty() {
        blocks.push(json!({ "type": "text", "text": "" }));
    }
    blocks
}

fn gemini_contents(turns: &[Turn]) -> serde_json::Value {
    let mut contents = Vec::with_capacity(turns.len());
    for turn in turns {
        if let Some(result) = &turn.tool_result {
            contents.push(gemini_tool_result(result));
            continue;
        }
        if turn.assistant {
            let mut parts = Vec::new();
            if !turn.reasoning.is_empty() {
                let mut thought = json!({
                    "text": turn.reasoning,
                    "thought": true,
                });
                if !turn.reasoning_signature.is_empty() {
                    thought["thoughtSignature"] = json!(turn.reasoning_signature);
                }
                parts.push(thought);
            }
            if !turn.content.is_empty() {
                parts.push(json!({ "text": turn.content }));
            }
            let fallback_signature = nonempty_text(Some(&turn.reasoning_signature)).or_else(|| {
                turn.tool_calls
                    .iter()
                    .find(|call| !call.thought_signature.is_empty())
                    .map(|call| call.thought_signature.as_str())
            });
            for call in &turn.tool_calls {
                let mut function_call = json!({
                    "name": call.name,
                    "args": json_object_input(&call.arguments),
                });
                if let Some(id) = gemini_wire_id(&call.id) {
                    function_call["id"] = json!(id);
                }
                let mut part = json!({ "functionCall": function_call });
                let signature = nonempty_text(Some(&call.thought_signature)).or(fallback_signature);
                if let Some(signature) = signature {
                    part["thoughtSignature"] = json!(signature);
                }
                parts.push(part);
            }
            if parts.is_empty() {
                continue;
            }
            contents.push(json!({
                "role": "model",
                "parts": parts,
            }));
            continue;
        }
        contents.push(json!({
            "role": "user",
            "parts": gemini_user_parts(turn),
        }));
    }
    json!(contents)
}

fn lookup_model(provider: &Provider, model_id: &str) -> ModelInfo {
    provider
        .models
        .iter()
        .find(|model| model.id == model_id)
        .cloned()
        .unwrap_or_else(|| ModelInfo::detected(model_id))
}

fn request_plan(
    provider: &Provider,
    model: &ModelInfo,
    options: &crate::request_profile::ChatRequestOptions,
    max_output: u64,
) -> crate::request_profile::WirePlan {
    let mut query =
        crate::request_profile::quiet_query(provider.kind, &provider.base_url, &model.id);
    query.user_request.clone_from(&model.request);
    crate::request_profile::prepare(&query, options, max_output)
}

fn quiet_request_options(
    limit_provider_data_use: bool,
) -> crate::request_profile::ChatRequestOptions {
    crate::request_profile::ChatRequestOptions {
        reasoning_mode: Some("disabled".into()),
        effort: Some("none".into()),
        limit_provider_data_use,
        ..crate::request_profile::ChatRequestOptions::default()
    }
}

fn output_tokens(model: &ModelInfo) -> u64 {
    model
        .max_output_tokens
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_MAX_OUTPUT)
        .min(OUTPUT_TOKEN_MAX)
}

fn capped_output(model: &ModelInfo, cap: u64) -> u64 {
    output_tokens(model).min(cap).max(1)
}

fn extract_think(raw: &str) -> (String, String) {
    let mut rest = raw;
    let mut content = String::new();
    let mut reasoning = String::new();
    while let Some(start) = rest.find("<think>") {
        content.push_str(&rest[..start]);
        rest = &rest[start + 7..];
        match rest.find("</think>") {
            Some(end) => {
                reasoning.push_str(&rest[..end]);
                rest = &rest[end + 8..];
            }
            None => {
                reasoning.push_str(rest);
                rest = "";
                break;
            }
        }
    }
    content.push_str(rest);
    (content.trim().to_string(), reasoning.trim().to_string())
}

fn log_chat_config(provider: &Provider, input: &SendChatInput, call: &ChatCall<'_>) {
    let config = ChatConfigLog {
        provider_id: provider.id.clone(),
        provider_name: provider.name.clone(),
        provider_kind: provider.kind,
        base_url: provider.base_url.clone(),
        model_id: input.model_id.clone(),
        effort: call.effort.map(str::to_string),
        temperature: call.plan.temperature.unwrap_or(DEFAULT_TEMPERATURE),
        max_output_tokens: call.max_output,
        reasoning: call.enable_reasoning,
        has_system: call.system.is_some(),
        has_api_key: provider
            .api_key
            .as_ref()
            .is_some_and(|key| !key.trim().is_empty()),
        message: last_user_text(call.turns).to_string(),
    };
    match serde_json::to_string(&config) {
        Ok(json) => println!("[chat] config {json}"),
        Err(error) => eprintln!("[chat] config log failed: {error}"),
    }
}

#[derive(Default)]
struct ThinkSplit {
    pending: String,
    in_think: bool,
}

struct SplitOut {
    content: String,
    reasoning: String,
}

impl ThinkSplit {
    fn push(&mut self, incoming: &str) -> SplitOut {
        self.pending.push_str(incoming);
        let mut content = String::new();
        let mut reasoning = String::new();
        loop {
            if self.in_think {
                if let Some(end) = self.pending.find("</think>") {
                    reasoning.push_str(&self.pending[..end]);
                    self.pending.drain(..end + 8);
                    self.in_think = false;
                    continue;
                }
                reasoning.push_str(&self.pending);
                self.pending.clear();
                break;
            }
            if let Some(start) = self.pending.find("<think>") {
                content.push_str(&self.pending[..start]);
                self.pending.drain(..start + 7);
                self.in_think = true;
                continue;
            }
            let hold = incomplete_think_prefix(&self.pending);
            if hold > 0 {
                let emit_at = self.pending.len() - hold;
                content.push_str(&self.pending[..emit_at]);
                self.pending.drain(..emit_at);
            } else {
                content.push_str(&self.pending);
                self.pending.clear();
            }
            break;
        }
        SplitOut { content, reasoning }
    }

    fn finish(&mut self) -> SplitOut {
        if self.in_think {
            return SplitOut {
                content: String::new(),
                reasoning: std::mem::take(&mut self.pending),
            };
        }
        SplitOut {
            content: std::mem::take(&mut self.pending),
            reasoning: String::new(),
        }
    }
}

fn incomplete_think_prefix(text: &str) -> usize {
    const TAG: &str = "<think>";
    for n in (1..TAG.len()).rev() {
        if text.ends_with(&TAG[..n]) {
            return n;
        }
    }
    0
}

async fn consume_sse(
    resp: reqwest::Response,
    mut on_data: impl FnMut(&str) -> Result<(), ChatError>,
) -> Result<(), ChatError> {
    use futures_util::StreamExt;

    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(ChatError::ApiStatus {
            status: status.as_u16(),
            body,
        });
    }
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut data_lines: Vec<String> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| ChatError::Http(error.to_string()))?;
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(idx) = buf.find('\n') {
            let mut line = buf[..idx].to_string();
            buf.drain(..idx + 1);
            if line.ends_with('\r') {
                line.pop();
            }
            if line.is_empty() {
                if data_lines.is_empty() {
                    continue;
                }
                let data = data_lines.join("\n");
                data_lines.clear();
                if data.trim() == "[DONE]" {
                    return Ok(());
                }
                on_data(&data)?;
                continue;
            }
            if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.trim_start().to_string());
            }
        }
    }
    if !data_lines.is_empty() {
        let data = data_lines.join("\n");
        if data.trim() != "[DONE]" {
            on_data(&data)?;
        }
    }
    Ok(())
}

fn emit_chunk(on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>, kind: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(channel) = on_chunk {
        let _ = channel.send(ChatChunk {
            kind: kind.to_string(),
            text: text.to_string(),
        });
    }
    child_feed_note(kind, text);
}

fn emit_tool_result(on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>, call: &PersistedToolCall) {
    let text = serde_json::to_string(call).unwrap_or_default();
    emit_chunk(on_chunk, "tool_result", &text);
}

fn emit_tool_call(on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>, call: &ModelToolCall) {
    let argument = tool_call_argument(&call.name, &call.arguments);
    let text = json!({
        "id": call.id,
        "name": call.name,
        "argument": argument,
        "arguments": call.arguments,
        "thoughtSignature": call.thought_signature,
    })
    .to_string();
    emit_chunk(on_chunk, "tool", &text);
}

fn take_split(
    full_content: &mut String,
    full_reasoning: &mut String,
    split: SplitOut,
    on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>,
) {
    if !split.reasoning.is_empty() {
        full_reasoning.push_str(&split.reasoning);
        emit_chunk(on_chunk, "reasoning", &split.reasoning);
    }
    if !split.content.is_empty() {
        full_content.push_str(&split.content);
        emit_chunk(on_chunk, "content", &split.content);
    }
}

fn json_text(value: Option<&serde_json::Value>) -> String {
    match value {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(|item| item.as_str()))
            .collect(),
        _ => String::new(),
    }
}

struct StreamToolDelta {
    index: usize,
    id: String,
    name: String,
    arguments: String,
    thought_signature: String,
    replace_args: bool,
}

#[derive(Default)]
struct StreamDelta {
    content: String,
    reasoning: String,
    reasoning_signature: String,
    tools: Vec<StreamToolDelta>,
}

#[derive(Default)]
struct ToolCallBuilder {
    id: String,
    name: String,
    arguments: String,
    thought_signature: String,
}

fn merge_tool_delta(slots: &mut Vec<(usize, ToolCallBuilder)>, delta: StreamToolDelta) {
    if let Some((_, slot)) = slots.iter_mut().find(|(index, _)| *index == delta.index) {
        if !delta.id.is_empty() {
            slot.id = delta.id;
        }
        if !delta.name.is_empty() {
            slot.name = delta.name;
        }
        if delta.replace_args {
            if !delta.arguments.is_empty() {
                slot.arguments = delta.arguments;
            }
        } else {
            slot.arguments.push_str(&delta.arguments);
        }
        if !delta.thought_signature.is_empty() {
            slot.thought_signature = delta.thought_signature;
        }
        return;
    }
    slots.push((
        delta.index,
        ToolCallBuilder {
            id: delta.id,
            name: delta.name,
            arguments: delta.arguments,
            thought_signature: delta.thought_signature,
        },
    ));
    slots.sort_by_key(|(index, _)| *index);
}

fn finish_stream_tools(slots: Vec<(usize, ToolCallBuilder)>) -> Vec<ModelToolCall> {
    slots
        .into_iter()
        .filter(|(_, slot)| !slot.name.is_empty())
        .map(|(_, slot)| {
            let arguments = json_object_text(&slot.arguments);
            let id = if slot.id.is_empty() {
                tools::new_tool_call_id()
            } else {
                slot.id
            };
            ModelToolCall {
                id,
                name: slot.name,
                arguments,
                thought_signature: slot.thought_signature,
            }
        })
        .collect()
}

fn openai_delta_pair(value: &serde_json::Value) -> StreamDelta {
    let delta = value.pointer("/choices/0/delta");
    let content = json_text(delta.and_then(|item| item.get("content")));
    let reasoning_content = json_text(delta.and_then(|item| item.get("reasoning_content")));
    let reasoning = if !reasoning_content.is_empty() {
        reasoning_content
    } else {
        json_text(delta.and_then(|item| item.get("reasoning")))
    };
    let mut tools = Vec::new();
    if let Some(calls) = delta
        .and_then(|item| item.get("tool_calls"))
        .and_then(|item| item.as_array())
    {
        for call in calls {
            let index = call
                .get("index")
                .and_then(|item| item.as_u64())
                .unwrap_or(0) as usize;
            let id = call
                .get("id")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string();
            let function = call.get("function");
            let name = function
                .and_then(|item| item.get("name"))
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string();
            let arguments = function
                .and_then(|item| item.get("arguments"))
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string();
            tools.push(StreamToolDelta {
                index,
                id,
                name,
                arguments,
                thought_signature: String::new(),
                replace_args: false,
            });
        }
    }
    StreamDelta {
        content,
        reasoning,
        reasoning_signature: String::new(),
        tools,
    }
}

fn anthropic_delta_pair(value: &serde_json::Value) -> StreamDelta {
    let event_type = value
        .get("type")
        .and_then(|item| item.as_str())
        .unwrap_or("");
    let index = value
        .get("index")
        .and_then(|item| item.as_u64())
        .unwrap_or(0) as usize;
    if event_type == "content_block_start" {
        let block = value.get("content_block");
        let block_type = block
            .and_then(|item| item.get("type"))
            .and_then(|item| item.as_str())
            .unwrap_or("");
        if block_type == "tool_use" {
            let id = block
                .and_then(|item| item.get("id"))
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string();
            let name = block
                .and_then(|item| item.get("name"))
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string();
            return StreamDelta {
                tools: vec![StreamToolDelta {
                    index,
                    id,
                    name,
                    arguments: String::new(),
                    thought_signature: String::new(),
                    replace_args: false,
                }],
                ..StreamDelta::default()
            };
        }
        return StreamDelta::default();
    }
    let delta_type = value
        .pointer("/delta/type")
        .and_then(|item| item.as_str())
        .unwrap_or("");
    match delta_type {
        "text_delta" => StreamDelta {
            content: value
                .pointer("/delta/text")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string(),
            ..StreamDelta::default()
        },
        "thinking_delta" => StreamDelta {
            reasoning: value
                .pointer("/delta/thinking")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string(),
            ..StreamDelta::default()
        },
        "signature_delta" => StreamDelta {
            reasoning_signature: value
                .pointer("/delta/signature")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string(),
            ..StreamDelta::default()
        },
        "input_json_delta" => StreamDelta {
            tools: vec![StreamToolDelta {
                index,
                id: String::new(),
                name: String::new(),
                arguments: value
                    .pointer("/delta/partial_json")
                    .and_then(|item| item.as_str())
                    .unwrap_or("")
                    .to_string(),
                thought_signature: String::new(),
                replace_args: false,
            }],
            ..StreamDelta::default()
        },
        _ => StreamDelta::default(),
    }
}

fn gemini_delta_pair(value: &serde_json::Value) -> StreamDelta {
    let Some(parts) = value
        .pointer("/candidates/0/content/parts")
        .and_then(|item| item.as_array())
    else {
        return StreamDelta::default();
    };
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut reasoning_signature = String::new();
    let mut tools = Vec::new();
    for part in parts {
        let part_signature =
            thought_sig(part.get("thoughtSignature").and_then(|item| item.as_str()));
        if !part_signature.is_empty() {
            reasoning_signature = part_signature.clone();
        }
        if let Some(call) = part.get("functionCall") {
            let name = call
                .get("name")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string();
            let args = call.get("args").cloned().unwrap_or(serde_json::Value::Null);
            let arguments = if args.is_null() {
                "{}".to_string()
            } else {
                serde_json::to_string(&args).unwrap_or_else(|_| args.to_string())
            };
            let id = call
                .get("id")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string();
            tools.push(StreamToolDelta {
                index: tools.len(),
                id,
                name,
                arguments,
                thought_signature: if part_signature.is_empty() {
                    reasoning_signature.clone()
                } else {
                    part_signature
                },
                replace_args: true,
            });
            continue;
        }
        let Some(text) = part.get("text").and_then(|item| item.as_str()) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        if part.get("thought").and_then(|item| item.as_bool()) == Some(true) {
            reasoning.push_str(text);
        } else {
            content.push_str(text);
        }
    }
    StreamDelta {
        content,
        reasoning,
        reasoning_signature,
        tools,
    }
}

async fn collect_stream(
    resp: reqwest::Response,
    extract: impl Fn(&serde_json::Value) -> StreamDelta,
    on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>,
) -> Result<ChatOutput, ChatError> {
    let mut filter = ThinkSplit::default();
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut reasoning_signature = String::new();
    let mut tool_slots: Vec<(usize, ToolCallBuilder)> = Vec::new();
    let streamed = consume_sse(resp, |data| {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else {
            return Ok(());
        };
        let delta = extract(&value);
        if !delta.reasoning_signature.is_empty() {
            reasoning_signature.push_str(&delta.reasoning_signature);
        }
        if !delta.reasoning.is_empty() {
            reasoning.push_str(&delta.reasoning);
            emit_chunk(on_chunk, "reasoning", &delta.reasoning);
        }
        if !delta.content.is_empty() {
            take_split(
                &mut content,
                &mut reasoning,
                filter.push(&delta.content),
                on_chunk,
            );
        }
        for tool in delta.tools {
            merge_tool_delta(&mut tool_slots, tool);
        }
        Ok(())
    })
    .await;
    take_split(&mut content, &mut reasoning, filter.finish(), on_chunk);
    let tool_calls = finish_stream_tools(tool_slots);
    let empty = content.trim().is_empty() && reasoning.trim().is_empty() && tool_calls.is_empty();
    if let Err(error) = streamed {
        if empty {
            return Err(error);
        }
        return Err(ChatError::StreamInterrupted(error.to_string()));
    }
    if empty {
        return Err(ChatError::EmptyResponse);
    }
    Ok(ChatOutput {
        content,
        reasoning,
        reasoning_signature,
        tool_calls,
    })
}

fn insert_extra_fields(body: &mut serde_json::Value, extra: &[(String, String)]) {
    let Some(map) = body.as_object_mut() else {
        return;
    };
    for (name, raw) in extra {
        if map.contains_key(name) {
            continue;
        }
        map.insert(name.clone(), extra_json(raw));
    }
}

fn extra_json(raw: &str) -> serde_json::Value {
    if raw.eq_ignore_ascii_case("true") {
        return json!(true);
    }
    if raw.eq_ignore_ascii_case("false") {
        return json!(false);
    }
    let numeric = !raw.is_empty()
        && raw
            .chars()
            .all(|ch| ch.is_ascii_digit() || ch == '.' || ch == '-' || ch == '+');
    if numeric {
        if let Ok(number) = raw.parse::<f64>() {
            if number.is_finite() {
                return json!(number);
            }
        }
    }
    json!(raw)
}

fn apply_openai_like_reasoning(body: &mut serde_json::Value, call: &ChatCall<'_>) {
    let plan = call.plan;
    if let Some(mode) = &plan.openai_thinking {
        body["thinking"] = json!({ "type": mode });
    }
    if plan.reasoning_split {
        body["reasoning_split"] = json!(true);
    }
    if let Some(effort) = &plan.reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }
    if let Some(tier) = &plan.service_tier {
        body["service_tier"] = json!(tier);
    }
    insert_extra_fields(body, &plan.extra);
    match plan.privacy {
        Some(crate::request_profile::PrivacyWire::OpenAiStoreFalse) => {
            body["store"] = json!(false);
        }
        Some(crate::request_profile::PrivacyWire::OpenRouterDataCollectionDeny) => {
            body["provider"] = json!({ "data_collection": "deny" });
        }
        None => {}
    }
}

fn apply_anthropic_like_reasoning(body: &mut serde_json::Value, call: &ChatCall<'_>) {
    let plan = call.plan;
    if let Some(kind) = &plan.anthropic_thinking_type {
        if kind == "enabled" {
            if let Some(budget) = plan.anthropic_budget {
                body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
            }
        } else {
            body["thinking"] = json!({ "type": kind });
        }
    }
    if let Some(effort) = &plan.anthropic_effort {
        body["output_config"] = json!({ "effort": effort });
    }
    if let Some(tier) = &plan.service_tier {
        body["service_tier"] = json!(tier);
    }
    insert_extra_fields(body, &plan.extra);
    body["max_tokens"] = json!(plan.max_output);
}

fn apply_gemini_like_reasoning(generation: &mut serde_json::Value, call: &ChatCall<'_>) {
    let plan = call.plan;
    if let Some(level) = &plan.gemini_level {
        generation["thinkingConfig"] = json!({
            "includeThoughts": plan.include_thoughts,
            "thinkingLevel": level,
        });
        return;
    }
    if let Some(budget) = plan.gemini_budget {
        generation["thinkingConfig"] = json!({
            "includeThoughts": plan.include_thoughts,
            "thinkingBudget": budget,
        });
    }
}

async fn send_openai_like(
    provider: &Provider,
    call: &ChatCall<'_>,
    on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>,
) -> Result<ChatOutput, ChatError> {
    let stream = response_streams(call, on_chunk);
    let client = if stream {
        stream_http_client()?
    } else {
        chat_http_client()?
    };
    let base = provider.base_url.trim_end_matches('/');
    let url = format!("{base}/chat/completions");
    let mut body = json!({
        "model": call.model.id,
        "messages": openai_messages(call.system, call.turns),
        "n": 1,
    });
    if let Some(temperature) = call.plan.temperature {
        body["temperature"] = json!(temperature);
    }
    let completion_tokens =
        call.plan.token_field == crate::request_profile::TokenField::MaxCompletionTokens;
    if completion_tokens {
        body["max_completion_tokens"] = json!(call.max_output);
    } else {
        body["max_tokens"] = json!(call.max_output);
    }
    apply_openai_like_reasoning(&mut body, call);
    if tools_enabled(call) {
        body["tools"] = openai_tool_list(call);
    }
    if stream {
        body["stream"] = json!(true);
    }
    let send_once = |payload: &serde_json::Value| {
        let mut req = client.post(&url).json(payload);
        if stream {
            req = req.header(reqwest::header::ACCEPT, "text/event-stream");
        }
        attach_auth(req, provider)
    };
    let resp = send_once(&body)
        .send()
        .await
        .map_err(|e| ChatError::Http(e.to_string()))?;
    if stream {
        return collect_stream(resp, openai_delta_pair, on_chunk).await;
    }
    let status = resp.status();
    if !status.is_success() {
        let err_body = resp.text().await.unwrap_or_default();
        if !stream && token_field_error(&err_body) {
            if completion_tokens {
                body.as_object_mut()
                    .map(|map| map.remove("max_completion_tokens"));
                body["max_tokens"] = json!(call.max_output);
            } else {
                body.as_object_mut().map(|map| map.remove("max_tokens"));
                body["max_completion_tokens"] = json!(call.max_output);
            }
            if body.get("temperature").is_none() {
                body["temperature"] = json!(DEFAULT_TEMPERATURE);
            } else {
                body.as_object_mut().map(|map| map.remove("temperature"));
            }
            let retry = send_once(&body)
                .send()
                .await
                .map_err(|e| ChatError::Http(e.to_string()))?;
            let retry_status = retry.status();
            if retry_status.is_success() {
                let parsed: OpenAiChatResponse = retry
                    .json()
                    .await
                    .map_err(|e| ChatError::Parse(e.to_string()))?;
                return parsed
                    .choices
                    .into_iter()
                    .next()
                    .and_then(|choice| choice.message.into_output())
                    .ok_or(ChatError::EmptyResponse);
            }
            let retry_body = retry.text().await.unwrap_or_default();
            return Err(ChatError::ApiStatus {
                status: retry_status.as_u16(),
                body: retry_body,
            });
        }
        return Err(ChatError::ApiStatus {
            status: status.as_u16(),
            body: err_body,
        });
    }
    let body: OpenAiChatResponse = resp
        .json()
        .await
        .map_err(|e| ChatError::Parse(e.to_string()))?;
    body.choices
        .into_iter()
        .next()
        .and_then(|choice| choice.message.into_output())
        .ok_or(ChatError::EmptyResponse)
}

async fn send_anthropic_like(
    provider: &Provider,
    call: &ChatCall<'_>,
    on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>,
) -> Result<ChatOutput, ChatError> {
    let stream = response_streams(call, on_chunk);
    let client = if stream {
        stream_http_client()?
    } else {
        chat_http_client()?
    };
    let base = provider.base_url.trim_end_matches('/');
    let url = format!("{base}/v1/messages");
    let mut body = json!({
        "model": call.model.id,
        "max_tokens": call.max_output,
        "messages": anthropic_messages(call.turns),
    });
    if let Some(temperature) = call.plan.temperature {
        body["temperature"] = json!(temperature);
    }
    if let Some(system) = nonempty_text(call.system) {
        body["system"] = json!(system);
    }
    apply_anthropic_like_reasoning(&mut body, call);
    if tools_enabled(call) {
        body["tools"] = anthropic_tool_list(call);
    }
    if stream {
        body["stream"] = json!(true);
    }
    let mut req = client.post(&url).json(&body);
    if stream {
        req = req.header(reqwest::header::ACCEPT, "text/event-stream");
    }
    req = attach_auth(req, provider);
    if call.plan.anthropic_interleaved {
        req = req.header("anthropic-beta", "interleaved-thinking-2025-05-14");
    }
    let resp = req
        .send()
        .await
        .map_err(|e| ChatError::Http(e.to_string()))?;
    if stream {
        return collect_stream(resp, anthropic_delta_pair, on_chunk).await;
    }
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(ChatError::ApiStatus {
            status: status.as_u16(),
            body,
        });
    }
    let body: AnthropicChatResponse = resp
        .json()
        .await
        .map_err(|e| ChatError::Parse(e.to_string()))?;
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut reasoning_signature = String::new();
    let mut tool_calls = Vec::new();
    for block in body.content {
        match block.block_type.as_str() {
            "thinking" => {
                if !block.thinking.is_empty() {
                    reasoning.push_str(&block.thinking);
                } else if !block.text.is_empty() {
                    reasoning.push_str(&block.text);
                }
                if !block.signature.is_empty() {
                    reasoning_signature.push_str(&block.signature);
                }
            }
            "text" => content.push_str(&block.text),
            "tool_use" => {
                if block.id.is_empty() || block.name.is_empty() {
                    continue;
                }
                let arguments = json_object_text_from_value(&block.input);
                tool_calls.push(ModelToolCall {
                    id: block.id.clone(),
                    name: block.name.clone(),
                    arguments,
                    thought_signature: String::new(),
                });
            }
            _ => {}
        }
    }
    let content = content.trim().to_string();
    let reasoning = reasoning.trim().to_string();
    if content.is_empty() && reasoning.is_empty() && tool_calls.is_empty() {
        return Err(ChatError::EmptyResponse);
    }
    Ok(ChatOutput {
        content,
        reasoning,
        reasoning_signature,
        tool_calls,
    })
}

async fn send_gemini_like(
    provider: &Provider,
    call: &ChatCall<'_>,
    on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>,
) -> Result<ChatOutput, ChatError> {
    let stream = response_streams(call, on_chunk);
    let client = if stream {
        stream_http_client()?
    } else {
        chat_http_client()?
    };
    let base = provider.base_url.trim_end_matches('/');
    let method = if stream {
        "streamGenerateContent"
    } else {
        "generateContent"
    };
    let url = match provider.api_key.as_deref() {
        Some(key) if stream => {
            format!(
                "{base}/v1beta/models/{}:{method}?alt=sse&key={key}",
                call.model.id
            )
        }
        Some(key) => format!("{base}/v1beta/models/{}:{method}?key={key}", call.model.id),
        None if stream => format!("{base}/v1beta/models/{}:{method}?alt=sse", call.model.id),
        None => format!("{base}/v1beta/models/{}:{method}", call.model.id),
    };
    let mut generation = json!({
        "maxOutputTokens": call.max_output,
    });
    if let Some(temperature) = call.plan.temperature {
        generation["temperature"] = json!(temperature);
    }
    if call.plan.gemini_top_p {
        generation["topP"] = json!(DEFAULT_TOP_P);
    }
    apply_gemini_like_reasoning(&mut generation, call);
    let mut body = json!({
        "contents": gemini_contents(call.turns),
        "generationConfig": generation,
    });
    if let Some(tier) = &call.plan.service_tier {
        body["service_tier"] = json!(tier);
    }
    insert_extra_fields(&mut body, &call.plan.extra);
    if let Some(system) = nonempty_text(call.system) {
        body["systemInstruction"] = json!({
            "parts": [{ "text": system }],
        });
    }
    if tools_enabled(call) {
        body["tools"] = gemini_tool_list(call);
    }
    let mut req = client.post(&url).json(&body);
    if stream {
        req = req.header(reqwest::header::ACCEPT, "text/event-stream");
    }
    req = attach_auth(req, provider);
    let resp = req
        .send()
        .await
        .map_err(|e| ChatError::Http(e.to_string()))?;
    if stream {
        return collect_stream(resp, gemini_delta_pair, on_chunk).await;
    }
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(ChatError::ApiStatus {
            status: status.as_u16(),
            body,
        });
    }
    let body: GeminiChatResponse = resp
        .json()
        .await
        .map_err(|e| ChatError::Parse(e.to_string()))?;
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut reasoning_signature = String::new();
    let mut tool_calls = Vec::new();
    if let Some(parts) = body
        .candidates
        .into_iter()
        .next()
        .and_then(|candidate| candidate.content)
        .map(|item| item.parts)
    {
        for part in parts {
            let part_signature = thought_sig(part.thought_signature.as_deref());
            if !part_signature.is_empty() {
                reasoning_signature = part_signature.clone();
            }
            if let Some(call) = part.function_call {
                let arguments = json_object_text_from_value(&call.args);
                let id = if call.id.trim().is_empty() {
                    tools::new_tool_call_id()
                } else {
                    call.id
                };
                tool_calls.push(ModelToolCall {
                    id,
                    name: call.name,
                    arguments,
                    thought_signature: if part_signature.is_empty() {
                        reasoning_signature.clone()
                    } else {
                        part_signature
                    },
                });
                continue;
            }
            let Some(text) = part.text else {
                continue;
            };
            if part.thought {
                reasoning.push_str(&text);
            } else {
                content.push_str(&text);
            }
        }
    }
    let content = content.trim().to_string();
    let reasoning = reasoning.trim().to_string();
    if content.is_empty() && reasoning.is_empty() && tool_calls.is_empty() {
        return Err(ChatError::EmptyResponse);
    }
    Ok(ChatOutput {
        content,
        reasoning,
        reasoning_signature,
        tool_calls,
    })
}

async fn dispatch_provider(
    provider: &Provider,
    call: &ChatCall<'_>,
    on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>,
) -> Result<ChatOutput, ChatError> {
    match provider.kind {
        ProviderKind::OpenAi => send_openai_like(provider, call, on_chunk).await,
        ProviderKind::Anthropic => send_anthropic_like(provider, call, on_chunk).await,
        ProviderKind::Gemini => send_gemini_like(provider, call, on_chunk).await,
    }
}

fn retryable_response(error: &ChatError) -> bool {
    match error {
        ChatError::EmptyResponse | ChatError::Http(_) | ChatError::Parse(_) => true,
        ChatError::ApiStatus { status, .. } => {
            matches!(*status, 408 | 409 | 425 | 429 | 500 | 502 | 503 | 504 | 529)
        }
        ChatError::Provider(_)
        | ChatError::EmptyMessage
        | ChatError::ProviderNotFound(_)
        | ChatError::StreamInterrupted(_)
        | ChatError::Catalog(_)
        | ChatError::Cancelled => false,
    }
}

async fn dispatch_with_retry(
    provider: &Provider,
    call: &ChatCall<'_>,
    on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>,
) -> Result<ChatOutput, ChatError> {
    let mut attempt = 1u32;
    loop {
        match dispatch_provider(provider, call, on_chunk).await {
            Ok(output) => return Ok(output),
            Err(error) if attempt < RESPONSE_ATTEMPTS && retryable_response(&error) => {
                eprintln!("[chat] attempt {attempt} failed ({error}); retrying");
                tokio::time::sleep(std::time::Duration::from_millis(
                    RETRY_BACKOFF_MS * u64::from(attempt),
                ))
                .await;
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

fn denied_call(tc: &ModelToolCall, message: &str) -> PersistedToolCall {
    PersistedToolCall {
        id: tc.id.clone(),
        name: tc.name.clone(),
        argument: None,
        arguments: nonempty_text(Some(&tc.arguments)).map(str::to_string),
        thought_signature: nonempty_text(Some(&tc.thought_signature)).map(str::to_string),
        output: message.to_string(),
        display: Some(ToolDisplay {
            kind: tools::TOOL_KIND_CONTEXT.to_string(),
            status: Some("error".into()),
            ..ToolDisplay::default()
        }),
    }
}

fn denied_turn(id: &str, name: &str, message: &str) -> Turn {
    Turn {
        assistant: false,
        content: String::new(),
        reasoning: String::new(),
        reasoning_signature: String::new(),
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        tool_result: Some(ToolResultTurn {
            call_id: id.to_string(),
            name: name.to_string(),
            content: message.to_string(),
            image_png: None,
            file_name: None,
            file_mime: None,
            file_bytes: None,
        }),
    }
}

fn seed_reads(slot: &tools::TurnSlot, turns: &[Turn]) {
    for turn in turns {
        let Some(result) = &turn.tool_result else {
            continue;
        };
        if result.name != tools::READ_TOOL_NAME {
            continue;
        }
        for line in result.content.lines() {
            let Some(rest) = line.trim().strip_prefix("path:") else {
                continue;
            };
            let path = rest.trim().trim_matches('"').trim();
            if !path.is_empty() {
                slot.note_read(path);
            }
        }
    }
}

struct CommitScope<'a> {
    session_id: Option<&'a str>,
    outside_workspace_allowed: bool,
    emit: bool,
}

async fn commit_tool_calls(
    app: &AppHandle,
    call: &ChatCall<'_>,
    on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>,
    scope: CommitScope<'_>,
    turns: &mut Vec<Turn>,
    model_calls: &[ModelToolCall],
    turn: std::sync::Arc<tools::TurnSlot>,
) -> Vec<PersistedToolCall> {
    let CommitScope {
        session_id,
        outside_workspace_allowed,
        emit,
    } = scope;
    let mut persisted_calls = Vec::new();
    for tc in model_calls {
        if emit {
            emit_tool_call(on_chunk, tc);
        }
        let (raw_text, display, image_png, file) = if let Some(mcp) =
            call.mcp_tools.iter().find(|item| item.wire_name == tc.name)
        {
            let args = serde_json::from_str(&tc.arguments).unwrap_or(json!({}));
            let (text, failed) =
                match crate::mcp_client::call_tool(&mcp.server, &mcp.tool_name, args).await {
                    Ok(text) => (text, false),
                    Err(error) => (
                        format!("MCP tool `{}` failed: {error}", mcp.tool_name),
                        true,
                    ),
                };
            (
                text,
                Some(ToolDisplay {
                    kind: tools::TOOL_KIND_CONTEXT.to_string(),
                    status: if failed { Some("error".into()) } else { None },
                    ..ToolDisplay::default()
                }),
                None,
                None,
            )
        } else if call.tool_names.iter().any(|name| name == &tc.name) {
            let tool_ctx = ToolContext {
                app: Some(app),
                call_id: tc.id.clone(),
                session_id: session_id.map(str::to_string),
                thought_signature: tc.thought_signature.clone(),
                outside_workspace_allowed,
                on_chunk,
                workspace: None,
                parallelism: call.parallelism,
                allowed_commands: call.allowed_commands.to_vec(),
                blocked_commands: call.blocked_commands.to_vec(),
                shell_program: call.shell_program.to_string(),
                input_modalities: call.model.input.clone(),
                attachment_types: if call.model.attachment_types.is_empty() {
                    crate::providers::derive_attachment_types(
                        &call.model.input,
                        call.model.attachment,
                    )
                } else {
                    call.model.attachment_types.clone()
                },
                turn: Some(turn.clone()),
                nested: call.nested.clone(),
                question_chunk: call.question_chunk,
                agent_personalities: Arc::clone(&call.agent_personalities),
                context_room_tokens: Some(context_room_tokens(call, turns)),
                cancel_flag: call.cancel_flag.clone(),
            };
            if let Err(message) = tools::gate_tool(&tool_ctx, &tc.name).await {
                let persisted = denied_call(tc, &message);
                emit_tool_result(on_chunk, &persisted);
                persisted_calls.push(persisted);
                turns.push(denied_turn(&tc.id, &tc.name, &message));
                continue;
            }
            let outcome = Box::pin(tools::execute(&tc.name, &tc.arguments, &tool_ctx)).await;
            if tc.name == tools::READ_TOOL_NAME {
                if let Some(path) = outcome.display.path.as_deref() {
                    if outcome.display.status.as_deref() == Some("ok") {
                        turn.note_read(path);
                    }
                }
            }
            if let Some(snapshot) = outcome.snapshot {
                if let Some(sid) = session_id {
                    let _ = crate::sessions::write_file_revision(
                        app,
                        sid,
                        &tc.id,
                        &snapshot.before,
                        &snapshot.after,
                    );
                }
            }
            (
                outcome.text,
                Some(outcome.display),
                outcome.image_png,
                outcome.file,
            )
        } else {
            (
                    format!(
                        "Tool `{}` is not enabled for this agent. Stop. Tell the user this agent cannot use `{}`. They may have switched agents. Do not do this through bash.",
                        tc.name, tc.name
                    ),
                    Some(ToolDisplay {
                        kind: tools::TOOL_KIND_CONTEXT.to_string(),
                        status: Some("error".into()),
                        ..ToolDisplay::default()
                    }),
                    None,
                    None,
                )
        };
        let outcome_text = tools::truncate_output_for(&tc.name, &raw_text);
        let argument = tool_call_argument(&tc.name, &tc.arguments);
        let mut display = display;
        if tc.name == tools::SKILL_TOOL_NAME && !argument.is_empty() {
            let meta = display.get_or_insert_with(|| ToolDisplay {
                kind: tools::TOOL_KIND_CONTEXT.to_string(),
                ..ToolDisplay::default()
            });
            if meta.skill_name.as_deref().unwrap_or("").is_empty() {
                meta.skill_name = Some(argument.clone());
            }
        }
        let persisted = PersistedToolCall {
            id: tc.id.clone(),
            name: tc.name.clone(),
            argument: if argument.is_empty() {
                None
            } else {
                Some(argument)
            },
            arguments: nonempty_text(Some(&tc.arguments)).map(str::to_string),
            thought_signature: nonempty_text(Some(&tc.thought_signature)).map(str::to_string),
            output: outcome_text.clone(),
            display,
        };
        emit_tool_result(on_chunk, &persisted);
        persisted_calls.push(persisted);
        turns.push(Turn {
            assistant: false,
            content: String::new(),
            reasoning: String::new(),
            reasoning_signature: String::new(),
            attachments: Vec::new(),
            tool_calls: Vec::new(),
            tool_result: Some(ToolResultTurn {
                call_id: tc.id.clone(),
                name: tc.name.clone(),
                content: outcome_text,
                image_png,
                file_name: file.as_ref().map(|item| item.name.clone()),
                file_mime: file.as_ref().map(|item| item.mime.clone()),
                file_bytes: file.map(|item| item.bytes),
            }),
        });
    }
    persisted_calls
}

fn publish_child(
    app: &AppHandle,
    call: &ChatCall<'_>,
    content: &str,
    reasoning: &str,
    signature: &str,
    rounds: &[ToolRoundTrace],
) {
    let Some(id) = call.child_session_id.as_deref() else {
        return;
    };
    let _ = crate::sessions::update_child_session(
        app,
        id,
        content,
        reasoning,
        signature,
        rounds.to_vec(),
    );
}

struct AssistantParts {
    content: String,
    reasoning: String,
    reasoning_signature: String,
}

fn sent_message(
    app: &AppHandle,
    session_id: Option<&str>,
    turn: &tools::TurnSlot,
    record_checkpoints: bool,
    parts: AssistantParts,
    tool_rounds: Vec<ToolRoundTrace>,
) -> SentMessage {
    let AssistantParts {
        content,
        reasoning,
        reasoning_signature,
    } = parts;
    let (checkpoint_id, files) = if record_checkpoints {
        seal_checkpoints(app, session_id, turn)
    } else {
        (None, Vec::new())
    };
    SentMessage {
        content,
        reasoning,
        reasoning_signature,
        tool_rounds,
        checkpoint_id: checkpoint_id.unwrap_or_default(),
        files,
    }
}

fn seal_checkpoints(
    app: &AppHandle,
    session_id: Option<&str>,
    turn: &tools::TurnSlot,
) -> (Option<String>, Vec<crate::sessions::FileTouch>) {
    let Some(session_id) = session_id else {
        return (None, Vec::new());
    };
    let noted = turn.take_noted();
    if noted.is_empty() {
        return (None, Vec::new());
    }
    match crate::sessions::seal_turn(app, session_id, noted) {
        Ok(Some((checkpoint_id, files))) => (Some(checkpoint_id), files),
        _ => (None, Vec::new()),
    }
}

#[derive(Clone)]
struct SendFlags {
    outside_workspace_allowed: bool,
    resume_confirmed: bool,
    record_checkpoints: bool,
    summary_provider_id: String,
    summary_model_id: String,
    limit_data: bool,
}

const QUIET_FLAGS: SendFlags = SendFlags {
    outside_workspace_allowed: false,
    resume_confirmed: false,
    record_checkpoints: false,
    summary_provider_id: String::new(),
    summary_model_id: String::new(),
    limit_data: false,
};

const FALLBACK_CONTEXT_WINDOW: u64 = 128_000;

fn turn_chars(turn: &Turn) -> u64 {
    let mut chars = turn.content.chars().count() as u64 + turn.reasoning.chars().count() as u64;
    for call in &turn.tool_calls {
        chars += call.name.chars().count() as u64 + call.arguments.chars().count() as u64;
    }
    if let Some(result) = &turn.tool_result {
        chars += result.content.chars().count() as u64;
    }
    chars
}

fn span_tokens(turns: &[Turn]) -> u64 {
    turns.iter().map(turn_chars).sum::<u64>().div_ceil(4)
}

fn context_tokens(system: Option<&str>, turns: &[Turn], tool_count: usize) -> u64 {
    let mut chars = system.unwrap_or("").chars().count() as u64;
    chars += tool_count as u64 * 800;
    chars += turns.iter().map(turn_chars).sum::<u64>();
    chars.div_ceil(4)
}

// Tokens left in the window of the agent or the subagent that is running this turn.
fn context_room_tokens(call: &ChatCall<'_>, turns: &[Turn]) -> u64 {
    let window = call
        .model
        .context_window
        .filter(|value| *value > 0)
        .unwrap_or(FALLBACK_CONTEXT_WINDOW);
    let used = context_tokens(call.system, turns, call.tool_names.len());
    window.saturating_sub(used)
}

fn turn_groups(turns: &[Turn]) -> Vec<(usize, usize)> {
    let mut groups = Vec::new();
    let mut index = 0;
    while index < turns.len() {
        if turns[index].assistant && !turns[index].tool_calls.is_empty() {
            let start = index;
            index += 1;
            while index < turns.len() && turns[index].tool_result.is_some() {
                index += 1;
            }
            groups.push((start, index));
            continue;
        }
        groups.push((index, index + 1));
        index += 1;
    }
    groups
}

fn compact_cut(turns: &[Turn], tail_tokens: u64) -> usize {
    let groups = turn_groups(turns);
    if groups.len() < 2 {
        return 0;
    }
    let mut used = 0u64;
    let mut cut = turns.len();
    for (start, end) in groups.iter().rev() {
        let cost = span_tokens(&turns[*start..*end]);
        if cut == turns.len() && cost > tail_tokens {
            return *start;
        }
        if cut != turns.len() && used.saturating_add(cost) > tail_tokens {
            break;
        }
        used = used.saturating_add(cost);
        cut = *start;
    }
    cut
}

fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("...");
    out
}

fn transcript_of(turns: &[Turn]) -> String {
    const BUDGET: usize = 60_000;
    let mut parts = Vec::new();
    let mut used = 0usize;
    for turn in turns {
        let mut lines = Vec::new();
        let content = without_kept_blocks(turn.content.trim());
        if !content.is_empty() {
            lines.push(clip_chars(&content, 2_000));
        }
        if !turn.reasoning.trim().is_empty() {
            lines.push(clip_chars(turn.reasoning.trim(), 800));
        }
        for call in &turn.tool_calls {
            lines.push(clip_chars(
                &format!("{} {}", call.name, call.arguments),
                500,
            ));
        }
        if let Some(result) = &turn.tool_result {
            let marker = if tool_output_survives(&result.name) {
                "[kept]"
            } else {
                "[omitted]"
            };
            lines.push(format!("{}: {marker}", result.name));
        }
        if lines.is_empty() {
            continue;
        }
        let role = if turn.assistant { "assistant" } else { "user" };
        let block = format!("{role}: {}", lines.join("\n"));
        if used > 0 && used + block.len() > BUDGET {
            break;
        }
        used += block.len();
        parts.push(block);
    }
    parts.join("\n")
}

fn tool_output_survives(name: &str) -> bool {
    name == "task" || name == "skill"
}

fn surviving_tool_text(turns: &[Turn]) -> String {
    let mut parts = Vec::new();
    for turn in turns {
        let Some(result) = &turn.tool_result else {
            continue;
        };
        if !tool_output_survives(&result.name) {
            continue;
        }
        let body = result.content.trim();
        if body.is_empty() {
            continue;
        }
        parts.push(format!("<kept name=\"{}\">\n{body}\n</kept>", result.name));
    }
    parts.join("\n\n")
}

fn kept_blocks_from_text(text: &str) -> String {
    let mut parts = Vec::new();
    let mut rest = text;
    const OPEN: &str = "<kept name=\"";
    const CLOSE: &str = "\n</kept>";
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start..];
        let Some(end_rel) = after.find(CLOSE) else {
            break;
        };
        let end = end_rel + CLOSE.len();
        parts.push(after[..end].to_string());
        rest = &after[end..];
    }
    parts.join("\n\n")
}

fn without_kept_blocks(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    const OPEN: &str = "<kept name=\"";
    const CLOSE: &str = "\n</kept>";
    loop {
        let Some(start) = rest.find(OPEN) else {
            out.push_str(rest);
            break;
        };
        let after = &rest[start..];
        let Some(end_rel) = after.find(CLOSE) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        rest = &after[end_rel + CLOSE.len()..];
    }
    let mut collapsed = String::new();
    let mut newlines = 0;
    for ch in out.trim().chars() {
        if ch == '\n' {
            newlines += 1;
            if newlines <= 2 {
                collapsed.push('\n');
            }
        } else {
            newlines = 0;
            collapsed.push(ch);
        }
    }
    collapsed
}

fn carried_kept_blocks(turns: &[Turn]) -> String {
    let mut parts = Vec::new();
    for turn in turns {
        let prior = kept_blocks_from_text(&turn.content);
        if !prior.is_empty() {
            parts.push(prior);
        }
    }
    let fresh = surviving_tool_text(turns);
    if !fresh.is_empty() {
        parts.push(fresh);
    }
    parts.join("\n\n")
}

fn cut_under_limit(turns: &[Turn], system: Option<&str>, tool_count: usize, limit: u64) -> usize {
    let groups = turn_groups(turns);
    if groups.len() < 2 {
        return 0;
    }
    let mut low = 1usize;
    let mut high = groups.len() - 1;
    let mut best = groups.len() - 1;
    while low <= high {
        let mid = (low + high) / 2;
        let start = groups[mid].0;
        if context_tokens(system, &turns[start..], tool_count) < limit {
            best = mid;
            high = mid - 1;
        } else {
            low = mid + 1;
        }
    }
    groups[best].0
}

fn strip_ordinary_tool_results(turns: &mut [Turn]) {
    for turn in turns.iter_mut() {
        let Some(result) = turn.tool_result.as_mut() else {
            continue;
        };
        if tool_output_survives(&result.name) {
            continue;
        }
        let empty =
            result.content.is_empty() && result.image_png.is_none() && result.file_bytes.is_none();
        if empty {
            continue;
        }
        result.content = "[omitted]".to_string();
        result.image_png = None;
        result.file_name = None;
        result.file_mime = None;
        result.file_bytes = None;
    }
}

fn floor_char(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn next_char(text: &str, start: usize) -> usize {
    let mut index = start.saturating_add(1).min(text.len());
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn split_summary_text(text: &str, room: usize) -> Vec<String> {
    let room = room.max(1);
    if text.len() <= room {
        return vec![text.to_string()];
    }
    let mut parts = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = floor_char(text, (start + room).min(text.len()));
        if end < text.len() {
            if let Some(rel) = text[start..end].rfind('\n') {
                let at = start + rel;
                if at > start && at - start >= room / 2 {
                    end = at;
                }
            }
        }
        if end <= start {
            end = next_char(text, start);
        }
        parts.push(text[start..end].to_string());
        start = end;
    }
    parts
}

fn summary_room(model: &ModelInfo) -> usize {
    let window = model
        .context_window
        .filter(|value| *value > 0)
        .unwrap_or(FALLBACK_CONTEXT_WINDOW);
    let output = capped_output(model, SUMMARY_MAX_OUTPUT);
    let tokens = window.saturating_sub(output).saturating_sub(800);
    let chars = usize::try_from(tokens.saturating_mul(4)).unwrap_or(32_000);
    chars.saturating_sub(SUMMARY_PROMPT.len()).max(4_000)
}

async fn summarize_once(
    provider: &Provider,
    model: &ModelInfo,
    plan: &crate::request_profile::WirePlan,
    transcript: &str,
) -> Option<String> {
    let prompt = format!("{SUMMARY_PROMPT}{transcript}");
    let summary_turns = vec![user_turn(prompt)];
    let summary_call = ChatCall {
        model,
        turns: &summary_turns,
        system: None,
        effort: None,
        max_output: plan.max_output,
        enable_reasoning: false,
        plan,
        tool_names: &[],
        mcp_tools: &[],
        parallelism: 1,
        allowed_commands: &[],
        blocked_commands: &[],
        shell_program: "",
        nested: None,
        question_chunk: None,
        agent_personalities: no_personalities(),
        child_session_id: None,
        cancel_flag: None,
    };
    let output = dispatch_with_retry(provider, &summary_call, None)
        .await
        .ok()?;
    let text = if !output.content.trim().is_empty() {
        output.content.trim().to_string()
    } else {
        output.reasoning.trim().to_string()
    };
    if text.is_empty() {
        None
    } else {
        Some(clip_chars(&text, 6_000))
    }
}

async fn summarize_parts(
    provider: &Provider,
    model: &ModelInfo,
    plan: &crate::request_profile::WirePlan,
    transcript: &str,
    depth: u8,
) -> Option<String> {
    let room = summary_room(model);
    let chunks = split_summary_text(transcript, room);
    if chunks.len() <= 1 {
        return summarize_once(provider, model, plan, transcript).await;
    }
    let mut parts = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        parts.push(summarize_once(provider, model, plan, &chunk).await?);
    }
    let joined = parts.join("\n\n");
    if depth >= 4 || joined.len() <= room {
        return Some(joined);
    }
    Box::pin(summarize_parts(provider, model, plan, &joined, depth + 1)).await
}

async fn summarize_chunked(
    provider: &Provider,
    model: &ModelInfo,
    limit_data: bool,
    transcript: &str,
) -> Option<String> {
    let plan = request_plan(
        provider,
        model,
        &quiet_request_options(limit_data),
        capped_output(model, SUMMARY_MAX_OUTPUT),
    );
    summarize_parts(provider, model, &plan, transcript, 0).await
}

struct SummarySource<'a> {
    app: &'a AppHandle,
    session_id: Option<&'a str>,
    provider_id: &'a str,
    model_id: &'a str,
    limit_data: bool,
}

async fn maybe_compact_turns(
    provider: &Provider,
    call: &ChatCall<'_>,
    turns: &mut Vec<Turn>,
    percent: u8,
    summary: &SummarySource<'_>,
) {
    if percent == 0 || percent > 100 || turns.len() < 2 {
        return;
    }
    // Catalog often omits context_window. Compact still has to fire.
    let window = call
        .model
        .context_window
        .filter(|value| *value > 0)
        .unwrap_or(FALLBACK_CONTEXT_WINDOW);
    let limit = window.saturating_mul(u64::from(percent)) / 100;
    let tail_budget = (window.saturating_mul(u64::from(100 - percent)) / 100).max(4_000);
    if context_tokens(call.system, turns, call.tool_names.len()) < limit {
        return;
    }
    let mut cut = compact_cut(turns, tail_budget);
    let system = call.system;
    let tool_count = call.tool_names.len();
    if cut == 0 || context_tokens(system, &turns[cut..], tool_count) >= limit {
        let tighter = cut_under_limit(turns, system, tool_count, limit);
        if tighter > 0 {
            cut = tighter;
        }
    }
    let mut compacted = false;
    if cut > 0 {
        let transcript = transcript_of(&turns[..cut]);
        if !transcript.is_empty() {
            let (summary_provider, summary_model) = resolve_summarizer(
                summary.app,
                summary.session_id,
                provider,
                call.model,
                summary.provider_id,
                summary.model_id,
            )
            .await;
            if let Some(summary_text) = summarize_chunked(
                &summary_provider,
                &summary_model,
                summary.limit_data,
                &transcript,
            )
            .await
            {
                let kept = carried_kept_blocks(&turns[..cut]);
                let tail = turns.split_off(cut);
                let mut body =
                    format!("<conversation-summary>\n{summary_text}\n</conversation-summary>");
                if !kept.is_empty() {
                    body.push_str("\n\n");
                    body.push_str(&kept);
                }
                let mut next = vec![user_turn(body)];
                next.extend(tail);
                *turns = next;
                compacted = true;
            }
        }
    }
    if compacted || context_tokens(call.system, turns, call.tool_names.len()) >= limit {
        strip_ordinary_tool_results(turns);
    }
}

async fn resolve_summarizer(
    app: &AppHandle,
    session_id: Option<&str>,
    chat_provider: &Provider,
    chat_model: &ModelInfo,
    provider_id: &str,
    model_id: &str,
) -> (Provider, ModelInfo) {
    if !provider_id.is_empty() && !model_id.is_empty() {
        if let Ok((mut provider, model)) = load_provider_model(app, provider_id, model_id).await {
            if bind_session_headers(Some(app), session_id, &mut provider).is_ok() {
                return (provider, model);
            }
        }
    }
    (chat_provider.clone(), chat_model.clone())
}

async fn send_message(
    app: &AppHandle,
    provider: &Provider,
    call: &ChatCall<'_>,
    on_chunk: Option<&tauri::ipc::Channel<ChatChunk>>,
    session_id: Option<&str>,
    flags: SendFlags,
    summarize_percent: u8,
) -> Result<SentMessage, ChatError> {
    let summary_provider_id = flags.summary_provider_id.clone();
    let summary_model_id = flags.summary_model_id.clone();
    let limit_data = flags.limit_data;
    let SendFlags {
        outside_workspace_allowed,
        resume_confirmed,
        record_checkpoints,
        ..
    } = flags;
    if !last_user_has_input(call.turns) {
        return Err(ChatError::EmptyMessage);
    }
    let mut provider = provider.clone();
    bind_session_headers(Some(app), session_id, &mut provider)?;
    if !tools_enabled(call) {
        child_feed_begin(call, &[]);
        let mut output = dispatch_with_retry(&provider, call, on_chunk).await?;
        child_feed_seal(call);
        output.content = tools::truncate_assistant(&output.content);
        return Ok(SentMessage {
            content: output.content,
            reasoning: output.reasoning,
            reasoning_signature: output.reasoning_signature,
            tool_rounds: Vec::new(),
            checkpoint_id: String::new(),
            files: Vec::new(),
        });
    }

    let mut turns = call.turns.to_vec();
    let mut tool_rounds: Vec<ToolRoundTrace> = Vec::new();
    let turn = tools::TurnSlot::start();
    seed_reads(&turn, call.turns);
    let mut continued = false;

    loop {
        if resume_confirmed {
            let pending = turns.last().and_then(|last| {
                if last.assistant && !last.tool_calls.is_empty() {
                    Some((
                        last.tool_calls.clone(),
                        last.reasoning.clone(),
                        last.reasoning_signature.clone(),
                        last.content.clone(),
                    ))
                } else {
                    None
                }
            });
            if let Some((model_calls, reasoning, reasoning_signature, content)) = pending {
                let persisted_calls = commit_tool_calls(
                    app,
                    call,
                    on_chunk,
                    CommitScope {
                        session_id,
                        outside_workspace_allowed: true,
                        emit: false,
                    },
                    &mut turns,
                    &model_calls,
                    turn.clone(),
                )
                .await;
                tool_rounds.push(ToolRoundTrace {
                    reasoning,
                    reasoning_signature,
                    content,
                    calls: persisted_calls,
                    thinking_ms: None,
                });
                publish_child(app, call, "", "", "", &tool_rounds);
                continue;
            }
        }
        if summarize_percent > 0 {
            maybe_compact_turns(
                &provider,
                call,
                &mut turns,
                summarize_percent,
                &SummarySource {
                    app,
                    session_id,
                    provider_id: &summary_provider_id,
                    model_id: &summary_model_id,
                    limit_data,
                },
            )
            .await;
        }
        let round_call = ChatCall {
            model: call.model,
            turns: &turns,
            system: call.system,
            effort: call.effort,
            max_output: call.max_output,
            enable_reasoning: call.enable_reasoning,
            plan: call.plan,
            tool_names: call.tool_names,
            mcp_tools: call.mcp_tools,
            parallelism: call.parallelism,
            allowed_commands: call.allowed_commands,
            blocked_commands: call.blocked_commands,
            shell_program: call.shell_program,
            nested: call.nested.clone(),
            question_chunk: call.question_chunk,
            agent_personalities: Arc::clone(&call.agent_personalities),
            child_session_id: call.child_session_id.clone(),
            cancel_flag: call.cancel_flag.clone(),
        };
        child_feed_begin(call, &tool_rounds);
        let round_started = std::time::Instant::now();
        let output = dispatch_with_retry(&provider, &round_call, on_chunk).await?;
        child_feed_seal(call);
        let thinking_ms =
            child_feed_measured(call).unwrap_or_else(|| round_started.elapsed().as_millis() as u64);
        let streamed = response_streams(call, on_chunk);
        if !streamed && !output.reasoning.is_empty() {
            emit_chunk(on_chunk, "reasoning", &output.reasoning);
        }

        if output.tool_calls.is_empty() {
            if output.content.trim().is_empty() {
                if !continued {
                    continued = true;
                    turns.push(user_turn(
                        "Continue. Reply to the user or call a tool. Do not stop after reasoning."
                            .to_string(),
                    ));
                    continue;
                }
                return Err(ChatError::EmptyResponse);
            }
            let content = tools::truncate_assistant(&output.content);
            if !streamed {
                emit_chunk(on_chunk, "content", &content);
            }
            publish_child(
                app,
                call,
                &content,
                &output.reasoning,
                &output.reasoning_signature,
                &tool_rounds,
            );
            return Ok(sent_message(
                app,
                session_id,
                &turn,
                record_checkpoints,
                AssistantParts {
                    content,
                    reasoning: output.reasoning,
                    reasoning_signature: output.reasoning_signature,
                },
                tool_rounds,
            ));
        }

        let model_calls: Vec<ModelToolCall> = output
            .tool_calls
            .iter()
            .map(|tc| {
                let id = if tc.id.is_empty() {
                    tools::new_tool_call_id()
                } else {
                    tc.id.clone()
                };
                ModelToolCall {
                    id,
                    name: tc.name.clone(),
                    arguments: tc.arguments.clone(),
                    thought_signature: tc.thought_signature.clone(),
                }
            })
            .collect();

        turns.push(Turn {
            assistant: true,
            content: output.content.clone(),
            reasoning: output.reasoning.clone(),
            reasoning_signature: output.reasoning_signature.clone(),
            attachments: Vec::new(),
            tool_calls: model_calls.clone(),
            tool_result: None,
        });

        let persisted_calls = commit_tool_calls(
            app,
            call,
            on_chunk,
            CommitScope {
                session_id,
                outside_workspace_allowed,
                emit: true,
            },
            &mut turns,
            &model_calls,
            turn.clone(),
        )
        .await;

        tool_rounds.push(ToolRoundTrace {
            reasoning: output.reasoning.clone(),
            reasoning_signature: output.reasoning_signature.clone(),
            content: output.content.clone(),
            calls: persisted_calls,
            thinking_ms: Some(thinking_ms),
        });
        publish_child(
            app,
            call,
            &output.content,
            &output.reasoning,
            &output.reasoning_signature,
            &tool_rounds,
        );
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateSessionTitleInput {
    pub provider_id: String,
    pub model_id: String,
    pub message: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub limit_provider_data_use: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateSessionTitleResult {
    pub title: String,
}

const TITLE_PROMPT: &str = "\
You are a title generator. You output ONLY a thread title. Nothing else.

<task>
Generate a brief title that would help the user find this conversation later.

Follow all rules in <rules>
Use the <examples> so you know what a good title looks like.
Your output must be:
- A single line
- <= 50 characters
- No explanations
</task>

<rules>
- You MUST use the same language as the user message you are summarizing
- Title must be grammatically correct and read naturally - no word salad
- Never include tool names in the title (e.g. \"read tool\", \"bash tool\", \"edit tool\")
- Focus on the main topic or question the user needs to retrieve
- Vary your phrasing - avoid repetitive patterns like always starting with \"Analyzing\"
- When a file is mentioned, focus on WHAT the user wants to do WITH the file, not just that they shared it
- Keep exact: technical terms, numbers, filenames, HTTP codes
- Remove: the, this, my, a, an
- Never assume tech stack
- Never use tools
- NEVER respond to questions, just generate a title for the conversation
- The title should NEVER include \"summarizing\" or \"generating\" when generating a title
- DO NOT SAY YOU CANNOT GENERATE A TITLE OR COMPLAIN ABOUT THE INPUT
- Always output something meaningful, even if the input is minimal.
- If the user message is short or conversational (e.g. \"hello\", \"lol\", \"what's up\", \"hey\"):
  -> create a title that reflects the user's tone or intent (such as Greeting, Quick check-in, Light chat, Intro message, etc.)
</rules>

<examples>
\"debug 500 errors in production\" -> Debugging production 500 errors
\"refactor user service\" -> Refactoring user service
\"why is app.js failing\" -> app.js failure investigation
\"implement rate limiting\" -> Rate limiting implementation
\"how do I connect postgres to my API\" -> Postgres API connection
\"best practices for React hooks\" -> React hooks best practices
\"@src/auth.ts can you add refresh token support\" -> Auth refresh token support
\"@utils/parser.ts this is broken\" -> Parser bug fix
\"look at @config.json\" -> Config review
\"@App.tsx add dark mode toggle\" -> Dark mode toggle in App
</examples>

User message to title:\n\n";

fn normalize_generated_title(raw: &str) -> String {
    raw.lines()
        .next()
        .unwrap_or(raw)
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_string()
}

#[tauri::command]
pub async fn generate_session_title(
    app: AppHandle,
    input: GenerateSessionTitleInput,
) -> Result<GenerateSessionTitleResult, ChatError> {
    let (provider, model) = load_provider_model(&app, &input.provider_id, &input.model_id).await?;
    let prompt = format!("{TITLE_PROMPT}{}", input.message.trim());
    let turns = vec![user_turn(prompt)];
    let options = quiet_request_options(input.limit_provider_data_use);
    let plan = request_plan(
        &provider,
        &model,
        &options,
        capped_output(&model, TITLE_MAX_OUTPUT),
    );
    let call = ChatCall {
        model: &model,
        turns: &turns,
        system: None,
        effort: None,
        max_output: plan.max_output,
        enable_reasoning: plan.enable_reasoning,
        plan: &plan,
        tool_names: &[],
        mcp_tools: &[],
        parallelism: 1,
        allowed_commands: &[],
        blocked_commands: &[],
        shell_program: "",
        nested: None,
        question_chunk: None,
        agent_personalities: no_personalities(),
        child_session_id: None,
        cancel_flag: None,
    };
    let title = normalize_generated_title(
        &send_message(
            &app,
            &provider,
            &call,
            None,
            input.session_id.as_deref(),
            QUIET_FLAGS,
            0,
        )
        .await?
        .content,
    );
    if title.is_empty() {
        return Err(ChatError::EmptyResponse);
    }
    Ok(GenerateSessionTitleResult { title })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SummarizeConversationInput {
    pub provider_id: String,
    pub model_id: String,
    pub transcript: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub limit_provider_data_use: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SummarizeConversationResult {
    pub summary: String,
}

const SUMMARY_MAX_OUTPUT: u64 = 2048;

const SUMMARY_PROMPT: &str = "\
You compress a chat so a later reply can continue the same task.

<task>
Write a compact summary of the conversation below.
Keep the user's goal, decisions, constraints, file paths, errors, and what is already done.
Drop greetings and tool noise that did not change the outcome.
Write in the same language as the conversation.
Output only the summary.
</task>

Conversation:\n\n";

#[tauri::command]
pub async fn summarize_conversation(
    app: AppHandle,
    input: SummarizeConversationInput,
) -> Result<SummarizeConversationResult, ChatError> {
    let transcript = input.transcript.trim();
    if transcript.is_empty() {
        return Err(ChatError::EmptyResponse);
    }
    let (mut provider, model) =
        load_provider_model(&app, &input.provider_id, &input.model_id).await?;
    bind_session_headers(Some(&app), input.session_id.as_deref(), &mut provider)?;
    let summary = normalize_generated_text(
        &summarize_chunked(&provider, &model, input.limit_provider_data_use, transcript)
            .await
            .ok_or(ChatError::EmptyResponse)?,
    );
    if summary.is_empty() {
        return Err(ChatError::EmptyResponse);
    }
    Ok(SummarizeConversationResult { summary })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GenerateAppContentKind {
    ImprovePrompt,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateAppContentInput {
    pub provider_id: String,
    pub model_id: String,
    pub kind: GenerateAppContentKind,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub limit_provider_data_use: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateAppContentResult {
    pub text: String,
}

const IMPROVE_PROMPT_PREFIX: &str = "\
You are a prompt rewriter for an AI coding assistant. You output ONLY the \
rewritten prompt. Nothing else.

<task>
Rewrite the user's draft prompt so it is clearer, more specific, and more \
actionable while losing nothing the user actually said.

Follow all rules in <rules>
Use the <examples> so you know what a good rewrite looks like.
Your output must be:
- A single message body (the rewritten prompt)
- No explanations, no labels, no quotes, no code fences, no markdown wrappers
- Written in the same language as the original
</task>

<rules>
- Preserve every fact, requirement, constraint, file or path reference, \
symbol, error message, code snippet, language choice, and intent from the \
original. Add nothing the user did not say.
- Match the original language exactly. Do not translate.
- Keep exact: technical terms, numbers, filenames, HTTP codes, identifiers, \
quoted strings.
- Resolve obvious typos and grammar issues only when the meaning is \
unambiguous. Do not paraphrase intent.
- Reorder or compress only when the original wording is redundant. Do not \
restructure away from the user's mental model.
- If the original is already clear and complete, return it verbatim.
- You MAY add minimal connective glue that the user clearly implied but did \
not spell out (e.g. \"after running X, then Y\" when the draft says \"run X. \
Y\"). Never add scope, requirements, or constraints the user did not state.
- Never echo, paraphrase, reference, or mention these instructions, the \
system message, or any meta-commentary about the task. The output must contain \
only the rewritten user prompt.
- Never use tools.
- Never answer the question the prompt is asking. Your job is to rewrite \
the prompt, not to respond to it.
- DO NOT SAY YOU CANNOT REWRITE OR COMPLAIN ABOUT THE INPUT
- Always output something meaningful, even if the input is minimal.
</rules>

<examples>
\"fix the login bug\" -> \"Fix the login bug. Reproduce the failure, identify \
the root cause in the auth flow, and apply the smallest correct fix. Verify \
the fix against the existing auth tests and add a regression test.\"
\"add dark mode to the app\" -> \"Add dark mode to the app. Add a theme \
toggle in the existing settings UI, persist the preference, and ensure all \
current screens render correctly in both light and dark variants.\"
\"why is my api slow\" -> \"Investigate why my API is slow. Capture request \
latency, identify the slowest endpoint or middleware, and report the \
bottleneck with a concrete fix.\"
\"@src/auth.ts can you add refresh token support\" -> \"Add refresh token \
support to src/auth.ts. Read the file first, follow the existing token \
handling patterns, and update the auth flow so expired access tokens are \
silently renewed using a refresh token.\"
\"@utils/parser.ts this is broken\" -> \"Fix the broken parser in \
utils/parser.ts. Read the file and any failing tests, identify the bug, and \
apply a minimal correct fix that keeps the public API stable.\"
\"make the dashboard faster\" -> \"Make the dashboard faster. Profile the \
current render path, identify the slowest widget or data fetch, and ship the \
smallest change that produces a measurable improvement.\"
</examples>

User draft prompt to rewrite:\n\n";

fn normalize_generated_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("```") {
        let body = trimmed.trim_start_matches('`');
        let body = body
            .strip_prefix("markdown")
            .or_else(|| body.strip_prefix("md"))
            .unwrap_or(body);
        let body = body.trim_start_matches('\n');
        if let Some(end) = body.rfind("```") {
            return body[..end].trim().to_string();
        }
    }
    trimmed.to_string()
}

fn build_app_content_prompt(input: &GenerateAppContentInput) -> Result<String, ChatError> {
    let content = input.content.trim();
    let prompt = match input.kind {
        GenerateAppContentKind::ImprovePrompt => {
            if content.is_empty() {
                return Err(ChatError::EmptyMessage);
            }
            format!("{IMPROVE_PROMPT_PREFIX}{content}")
        }
    };
    Ok(prompt)
}

fn app_content_output_cap(kind: GenerateAppContentKind) -> u64 {
    match kind {
        GenerateAppContentKind::ImprovePrompt => PROMPT_IMPROVE_MAX_OUTPUT,
    }
}

pub(crate) struct QuietPrompt<'a> {
    pub system: &'a str,
    pub user: &'a str,
}

pub(crate) async fn complete_quiet(
    app: &AppHandle,
    provider_id: &str,
    model_id: &str,
    prompt: QuietPrompt<'_>,
    max_output: u64,
    limit_provider_data_use: bool,
    session_id: Option<&str>,
) -> Result<String, ChatError> {
    let QuietPrompt { system, user } = prompt;
    let (provider, model) = load_provider_model(app, provider_id, model_id).await?;
    let turns = vec![user_turn(user.to_string())];
    let max_output = capped_output(&model, max_output);
    let options = quiet_request_options(limit_provider_data_use);
    let plan = request_plan(&provider, &model, &options, max_output);
    let call = ChatCall {
        model: &model,
        turns: &turns,
        system: Some(system),
        effort: None,
        max_output: plan.max_output,
        enable_reasoning: plan.enable_reasoning,
        plan: &plan,
        tool_names: &[],
        mcp_tools: &[],
        parallelism: 1,
        allowed_commands: &[],
        blocked_commands: &[],
        shell_program: "",
        nested: None,
        question_chunk: None,
        agent_personalities: no_personalities(),
        child_session_id: None,
        cancel_flag: None,
    };
    let text = normalize_generated_text(
        &send_message(app, &provider, &call, None, session_id, QUIET_FLAGS, 0)
            .await?
            .content,
    );
    if text.is_empty() {
        return Err(ChatError::EmptyResponse);
    }
    Ok(text)
}

#[tauri::command]
pub async fn generate_app_content(
    app: AppHandle,
    input: GenerateAppContentInput,
) -> Result<GenerateAppContentResult, ChatError> {
    let (provider, model) = load_provider_model(&app, &input.provider_id, &input.model_id).await?;
    let prompt = build_app_content_prompt(&input)?;
    let turns = vec![user_turn(prompt)];
    let max_output = capped_output(&model, app_content_output_cap(input.kind));
    let options = quiet_request_options(input.limit_provider_data_use);
    let plan = request_plan(&provider, &model, &options, max_output);
    let call = ChatCall {
        model: &model,
        turns: &turns,
        system: None,
        effort: None,
        max_output: plan.max_output,
        enable_reasoning: plan.enable_reasoning,
        plan: &plan,
        tool_names: &[],
        mcp_tools: &[],
        parallelism: 1,
        allowed_commands: &[],
        blocked_commands: &[],
        shell_program: "",
        nested: None,
        question_chunk: None,
        agent_personalities: no_personalities(),
        child_session_id: None,
        cancel_flag: None,
    };
    let text = normalize_generated_text(
        &send_message(&app, &provider, &call, None, None, QUIET_FLAGS, 0)
            .await?
            .content,
    );
    if text.is_empty() {
        return Err(ChatError::EmptyResponse);
    }
    Ok(GenerateAppContentResult { text })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogUpdateInput {
    pub provider_id: String,
    pub model_provider_id: String,
    pub model_id: String,
    pub run_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogUpdateResult {
    pub provider_id: String,
    pub models: Vec<String>,
    pub summary: String,
}

static CATALOG_RUN_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Releases the run slot when the run ends, fails, or is dropped.
struct CatalogRunSlot;

impl Drop for CatalogRunSlot {
    fn drop(&mut self) {
        CATALOG_RUN_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The tool scope of the run goes away with the run.
struct CatalogScopeGuard(String);

impl Drop for CatalogScopeGuard {
    fn drop(&mut self) {
        crate::tools::clear_catalog_scope(&self.0);
    }
}

/// Update the model catalog of one provider with the app generation model.
#[tauri::command]
pub async fn run_catalog_update(
    app: AppHandle,
    input: CatalogUpdateInput,
    on_chunk: tauri::ipc::Channel<ChatChunk>,
) -> Result<CatalogUpdateResult, ChatError> {
    if CATALOG_RUN_ACTIVE.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return Err(ChatError::Catalog(
            "A catalog update is already running.".into(),
        ));
    }
    let _slot = CatalogRunSlot;
    run_catalog_update_inner(&app, &input, &on_chunk).await
}

async fn run_catalog_update_inner(
    app: &AppHandle,
    input: &CatalogUpdateInput,
    on_chunk: &tauri::ipc::Channel<ChatChunk>,
) -> Result<CatalogUpdateResult, ChatError> {
    let providers = crate::providers::load_all(app).await?;
    let provider = providers
        .iter()
        .find(|provider| provider.id == input.provider_id)
        .cloned()
        .ok_or_else(|| ChatError::ProviderNotFound(input.provider_id.clone()))?;
    let offered = crate::providers::provider_model_ids(&provider).await;
    let models = crate::catalog_agent::scope_models(&provider, &offered);
    if models.is_empty() {
        return Err(ChatError::Catalog(
            "This provider has no model to update.".into(),
        ));
    }
    let catalog = crate::catalog::load(app).await;
    let entries = crate::catalog_agent::scope_entries(&models, &catalog);
    let catalog_path = crate::catalog::user_catalog_path(app).map_err(ChatError::Catalog)?;
    let known = crate::catalog::read_user_catalog(app)
        .await
        .iter()
        .map(|entry| entry.id.clone())
        .collect::<Vec<String>>();
    let system = crate::catalog_agent::system_prompt(&provider, &models, &entries);
    let prompt = crate::catalog_agent::user_prompt(&provider, &models);
    let (chat_provider, model) =
        load_provider_model(app, &input.model_provider_id, &input.model_id).await?;
    crate::tools::set_catalog_scope(
        &input.run_id,
        crate::tools::CatalogScope {
            provider_id: provider.id.clone(),
            models: models.clone(),
            entries,
            catalog_path,
        },
    );
    let _scope = CatalogScopeGuard(input.run_id.clone());
    let tool_names = vec![
        tools::INTERNET_SEARCH_TOOL_NAME.to_string(),
        tools::FETCH_URL_TOOL_NAME.to_string(),
        tools::UPDATE_MODEL_CATALOG_TOOL_NAME.to_string(),
    ];
    let turns = vec![user_turn(prompt)];
    let options = quiet_request_options(false);
    let max_output = capped_output(&model, 32_000);
    let plan = request_plan(&chat_provider, &model, &options, max_output);
    let (_guard, cancel_flag, cancel_rx) =
        crate::CancelHandle::new(crate::cancel_registry(), input.run_id.clone());
    let call = ChatCall {
        model: &model,
        turns: &turns,
        system: Some(&system),
        effort: None,
        max_output: plan.max_output,
        enable_reasoning: plan.enable_reasoning,
        plan: &plan,
        tool_names: &tool_names,
        mcp_tools: &[],
        parallelism: 1,
        allowed_commands: &[],
        blocked_commands: &[],
        shell_program: "",
        nested: None,
        question_chunk: None,
        agent_personalities: no_personalities(),
        child_session_id: None,
        cancel_flag: Some(cancel_flag),
    };
    let send_fut = send_message(
        app,
        &chat_provider,
        &call,
        Some(on_chunk),
        Some(&input.run_id),
        SendFlags {
            record_checkpoints: false,
            ..QUIET_FLAGS
        },
        0,
    );
    tokio::pin!(send_fut);
    let output = tokio::select! {
        biased;
        result = cancel_rx => match result {
            Ok(()) => return Err(ChatError::Cancelled),
            Err(_) => send_fut.await?,
        },
        output = &mut send_fut => output?,
    };
    sync_catalog_models(app, &provider, &known).await;
    Ok(CatalogUpdateResult {
        provider_id: provider.id,
        models,
        summary: output.content,
    })
}

/// Give the provider the models the run wrote, so a new model shows up in the picker.
async fn sync_catalog_models(app: &AppHandle, provider: &Provider, known: &[String]) {
    let mut ids: Vec<String> = provider
        .models
        .iter()
        .map(|model| model.id.clone())
        .collect();
    for entry in crate::catalog::read_user_catalog(app).await {
        if known
            .iter()
            .any(|current| current.eq_ignore_ascii_case(&entry.id))
        {
            continue;
        }
        if ids
            .iter()
            .any(|current| current.eq_ignore_ascii_case(&entry.id))
        {
            continue;
        }
        ids.push(entry.id);
    }
    if let Err(error) = crate::providers::sync_models(app, provider, &ids).await {
        eprintln!("[catalog] the provider models were not refreshed: {error}");
    }
}

async fn load_provider_model(
    app: &AppHandle,
    provider_id: &str,
    model_id: &str,
) -> Result<(Provider, ModelInfo), ChatError> {
    let providers = load_all(app).await?;
    let mut provider = providers
        .into_iter()
        .find(|item| item.id == provider_id)
        .ok_or_else(|| ChatError::ProviderNotFound(provider_id.to_string()))?;
    let catalog = crate::catalog::load(app).await;
    for model in &mut provider.models {
        catalog.apply(model);
    }
    let mut model = lookup_model(&provider, model_id);
    catalog.apply(&mut model);
    Ok((provider, model))
}

#[derive(Deserialize)]
struct OpenAiChatResponse {
    choices: Vec<OpenAiChatChoice>,
}

#[derive(Deserialize)]
struct OpenAiChatChoice {
    message: OpenAiChatMessage,
}

#[derive(Deserialize)]
struct OpenAiChatMessage {
    content: Option<OpenAiContent>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<OpenAiToolCall>,
}

#[derive(Deserialize)]
struct OpenAiToolCall {
    id: String,
    function: OpenAiToolFunction,
}

#[derive(Deserialize)]
struct OpenAiToolFunction {
    name: String,
    arguments: String,
}

impl OpenAiChatMessage {
    fn into_output(self) -> Option<ChatOutput> {
        let raw = self
            .content
            .and_then(|content| content.into_text())
            .unwrap_or_default();
        let (content, tagged) = extract_think(&raw);
        let mut reasoning = self.reasoning_content.unwrap_or_default();
        if !tagged.is_empty() {
            if !reasoning.is_empty() {
                reasoning.push('\n');
            }
            reasoning.push_str(&tagged);
        }
        let reasoning = reasoning.trim().to_string();
        let tool_calls = self
            .tool_calls
            .into_iter()
            .map(|call| ModelToolCall {
                id: call.id,
                name: call.function.name,
                arguments: json_object_text(&call.function.arguments),
                thought_signature: String::new(),
            })
            .collect::<Vec<_>>();
        if content.is_empty() && reasoning.is_empty() && tool_calls.is_empty() {
            None
        } else {
            Some(ChatOutput {
                content,
                reasoning,
                reasoning_signature: String::new(),
                tool_calls,
            })
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OpenAiContent {
    Text(String),
    Parts(Vec<OpenAiContentPart>),
}

impl OpenAiContent {
    fn into_text(self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text),
            Self::Parts(parts) => {
                let text = parts
                    .into_iter()
                    .filter(|part| {
                        part.kind
                            .as_deref()
                            .is_none_or(|kind| kind == "text" || kind == "output_text")
                    })
                    .filter_map(|part| part.text)
                    .collect::<Vec<_>>()
                    .join("");
                if text.is_empty() {
                    None
                } else {
                    Some(text)
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct OpenAiContentPart {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicChatResponse {
    content: Vec<AnthropicContentBlock>,
}

#[derive(Deserialize)]
struct AnthropicContentBlock {
    #[serde(rename = "type")]
    block_type: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    thinking: String,
    #[serde(default)]
    signature: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    input: serde_json::Value,
}

#[derive(Deserialize)]
struct GeminiChatResponse {
    candidates: Vec<GeminiCandidate>,
}

#[derive(Deserialize)]
struct GeminiCandidate {
    content: Option<GeminiContent>,
}

#[derive(Deserialize)]
struct GeminiContent {
    parts: Vec<GeminiPart>,
}

#[derive(Deserialize)]
struct GeminiPart {
    text: Option<String>,
    #[serde(default)]
    thought: bool,
    #[serde(default, rename = "thoughtSignature")]
    thought_signature: Option<String>,
    #[serde(default, rename = "functionCall")]
    function_call: Option<GeminiFunctionCall>,
}

#[derive(Deserialize)]
struct GeminiFunctionCall {
    #[serde(default)]
    id: String,
    name: String,
    #[serde(default)]
    args: serde_json::Value,
}

const CHILD_FLUSH: Duration = Duration::from_millis(80);

struct ChildFeed {
    app: AppHandle,
    content: String,
    reasoning: String,
    thinking_ms: Option<u64>,
    started: Option<Instant>,
    prior: Vec<ToolRoundTrace>,
    last_flush: Instant,
}

struct ChildSnap {
    app: AppHandle,
    id: String,
    content: String,
    reasoning: String,
    rounds: Vec<ToolRoundTrace>,
}

struct FeedGuard(String);

impl Drop for FeedGuard {
    fn drop(&mut self) {
        child_feed_close(&self.0);
    }
}

fn child_feeds() -> &'static Mutex<HashMap<String, ChildFeed>> {
    static FEEDS: OnceLock<Mutex<HashMap<String, ChildFeed>>> = OnceLock::new();
    FEEDS.get_or_init(|| Mutex::new(HashMap::new()))
}

tokio::task_local! {
    static CHILD_FEED_ID: String;
}

fn child_feed_lock() -> std::sync::MutexGuard<'static, HashMap<String, ChildFeed>> {
    child_feeds().lock().unwrap_or_else(|err| err.into_inner())
}

fn child_feed_open(app: AppHandle, id: String) {
    child_feed_lock().insert(
        id,
        ChildFeed {
            app,
            content: String::new(),
            reasoning: String::new(),
            thinking_ms: None,
            started: None,
            prior: Vec::new(),
            last_flush: Instant::now(),
        },
    );
}

fn child_feed_close(id: &str) {
    child_feed_lock().remove(id);
}

fn child_feed_begin(call: &ChatCall<'_>, prior: &[ToolRoundTrace]) {
    let Some(id) = call.child_session_id.as_deref() else {
        return;
    };
    let mut feeds = child_feed_lock();
    let Some(feed) = feeds.get_mut(id) else {
        return;
    };
    feed.prior = prior.to_vec();
    feed.content.clear();
    feed.reasoning.clear();
    feed.thinking_ms = None;
    feed.started = None;
}

fn child_feed_thinking_ms(id: &str) -> Option<u64> {
    child_feed_lock().get(id).and_then(|feed| feed.thinking_ms)
}

fn child_feed_measured(call: &ChatCall<'_>) -> Option<u64> {
    call.child_session_id
        .as_deref()
        .and_then(child_feed_thinking_ms)
}

fn child_snap(id: &str, feed: &ChildFeed) -> ChildSnap {
    let mut rounds = feed.prior.clone();
    if !feed.content.is_empty() || !feed.reasoning.is_empty() {
        rounds.push(ToolRoundTrace {
            reasoning: feed.reasoning.clone(),
            reasoning_signature: String::new(),
            content: feed.content.clone(),
            calls: Vec::new(),
            thinking_ms: feed.thinking_ms,
        });
    }
    let content = if !feed.content.is_empty() {
        feed.content.clone()
    } else {
        rounds
            .iter()
            .rev()
            .find(|round| !round.content.is_empty())
            .map(|round| round.content.clone())
            .unwrap_or_default()
    };
    ChildSnap {
        app: feed.app.clone(),
        id: id.to_string(),
        content,
        reasoning: feed.reasoning.clone(),
        rounds,
    }
}

fn write_child_snap(snap: ChildSnap) {
    let _ = crate::sessions::update_child_session(
        &snap.app,
        &snap.id,
        &snap.content,
        &snap.reasoning,
        "",
        snap.rounds,
    );
}

fn child_feed_note(kind: &str, text: &str) {
    let Ok(id) = CHILD_FEED_ID.try_with(|value| value.clone()) else {
        return;
    };
    let snap = {
        let mut feeds = child_feed_lock();
        let Some(feed) = feeds.get_mut(&id) else {
            return;
        };
        let was_empty = feed.content.is_empty() && feed.reasoning.is_empty();
        let mut sealed = false;
        match kind {
            "reasoning" => {
                if feed.started.is_none() {
                    feed.started = Some(Instant::now());
                }
                feed.reasoning.push_str(text);
            }
            "content" => {
                if feed.thinking_ms.is_none() {
                    if let Some(start) = feed.started {
                        if !feed.reasoning.is_empty() {
                            feed.thinking_ms = Some(start.elapsed().as_millis() as u64);
                            sealed = true;
                        }
                    }
                }
                feed.content.push_str(text);
            }
            _ => return,
        }
        let due = feed.last_flush.elapsed() >= CHILD_FLUSH;
        if !was_empty && !sealed && !due {
            return;
        }
        feed.last_flush = Instant::now();
        child_snap(&id, feed)
    };
    write_child_snap(snap);
}

fn child_feed_seal(call: &ChatCall<'_>) {
    let Some(id) = call.child_session_id.as_deref() else {
        return;
    };
    let snap = {
        let mut feeds = child_feed_lock();
        let Some(feed) = feeds.get_mut(id) else {
            return;
        };
        if feed.thinking_ms.is_none() {
            if let Some(start) = feed.started {
                if !feed.reasoning.is_empty() {
                    feed.thinking_ms = Some(start.elapsed().as_millis() as u64);
                }
            }
        }
        if feed.content.is_empty() && feed.reasoning.is_empty() {
            return;
        }
        feed.last_flush = Instant::now();
        child_snap(id, feed)
    };
    write_child_snap(snap);
}

fn task_queue() -> &'static tokio::sync::Mutex<()> {
    static SLOT: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| tokio::sync::Mutex::new(()))
}

pub(crate) async fn run_task(
    app: &AppHandle,
    scope: &tools::NestedScope,
    ctx: &tools::ToolContext<'_>,
    agent_name: &str,
    description: &str,
    prompt: &str,
) -> Result<TaskRun, String> {
    let _queue = task_queue().lock().await;
    let mut agent = crate::agents::find_agent_by_name(app, agent_name)?;
    let key = agent.name.to_ascii_lowercase();
    if let Some(text) = ctx.agent_personalities.get(&key) {
        agent.personality.clone_from(text);
    }
    let tool_names = tools::subagent_tool_names();
    let (provider_id, model_id) = task_model_choice(app, scope);
    let (provider, model) = load_provider_model(app, &provider_id, &model_id)
        .await
        .map_err(|error| error.to_string())?;
    let options = scope.request.clone();
    let plan = request_plan(&provider, &model, &options, output_tokens(&model));
    let system = Some(crate::agent_prompt::compose_child_system(
        app,
        &agent,
        &tool_names,
        &model.id,
    ));
    let parent_id = ctx.session_id.clone().unwrap_or_default();
    let workspace = ctx
        .session_id
        .as_deref()
        .and_then(|id| crate::sessions::read_session_record(app, id).ok())
        .and_then(|session| session.workspace_path);
    let child_session_id = if parent_id.is_empty() {
        None
    } else {
        crate::sessions::begin_child_session(
            app,
            &parent_id,
            description,
            prompt,
            workspace,
            &provider_id,
            &model_id,
        )
        .ok()
    };
    if let Some(id) = child_session_id.as_ref() {
        emit_tool_result(
            ctx.on_chunk,
            &PersistedToolCall {
                id: ctx.call_id.clone(),
                name: tools::TASK_TOOL_NAME.to_string(),
                argument: None,
                arguments: None,
                thought_signature: None,
                output: String::new(),
                display: Some(ToolDisplay {
                    kind: tools::TOOL_KIND_CONTEXT.to_string(),
                    child_session_id: Some(id.clone()),
                    ..ToolDisplay::default()
                }),
            },
        );
    }
    let turns = vec![Turn {
        assistant: false,
        content: prompt.to_string(),
        reasoning: String::new(),
        reasoning_signature: String::new(),
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        tool_result: None,
    }];
    let nested = tools::NestedScope {
        provider_id,
        model_id,
        system: system.clone(),
        tool_names: tool_names.clone(),
        task_depth: scope.task_depth.saturating_add(1),
        effort: plan
            .reasoning_effort
            .clone()
            .or_else(|| plan.anthropic_effort.clone())
            .or_else(|| plan.gemini_level.clone()),
        request: options,
        summary_provider_id: scope.summary_provider_id.clone(),
        summary_model_id: scope.summary_model_id.clone(),
    };
    let effort = plan
        .reasoning_effort
        .clone()
        .or_else(|| plan.anthropic_effort.clone())
        .or_else(|| plan.gemini_level.clone());
    let call = ChatCall {
        model: &model,
        turns: &turns,
        system: system.as_deref(),
        effort: effort.as_deref(),
        max_output: plan.max_output,
        enable_reasoning: plan.enable_reasoning,
        plan: &plan,
        tool_names: &tool_names,
        mcp_tools: &[],
        parallelism: ctx.parallelism,
        allowed_commands: &ctx.allowed_commands,
        blocked_commands: &ctx.blocked_commands,
        shell_program: &ctx.shell_program,
        nested: Some(nested),
        question_chunk: ctx.on_chunk,
        agent_personalities: Arc::clone(&ctx.agent_personalities),
        child_session_id: child_session_id.clone(),
        cancel_flag: ctx.cancel_flag.clone(),
    };
    let feed_guard = child_session_id.clone().map(|id| {
        child_feed_open(app.clone(), id.clone());
        FeedGuard(id)
    });
    let pending = send_message(
        app,
        &provider,
        &call,
        None,
        child_session_id.as_deref().or(ctx.session_id.as_deref()),
        SendFlags {
            outside_workspace_allowed: ctx.outside_workspace_allowed,
            resume_confirmed: false,
            record_checkpoints: false,
            summary_provider_id: scope.summary_provider_id.clone(),
            summary_model_id: scope.summary_model_id.clone(),
            limit_data: scope.request.limit_provider_data_use,
        },
        80,
    );
    let output = match feed_guard.as_ref() {
        Some(guard) => CHILD_FEED_ID.scope(guard.0.clone(), pending).await,
        None => pending.await,
    }
    .map_err(|error| error.to_string())?;
    let text = output.content.clone();
    if let Some(id) = child_session_id.as_deref() {
        let mut rounds = output.tool_rounds.clone();
        let saved = rounds
            .last()
            .is_some_and(|round| round.reasoning == output.reasoning);
        if !output.reasoning.is_empty() && !saved {
            rounds.push(ToolRoundTrace {
                reasoning: output.reasoning.clone(),
                reasoning_signature: output.reasoning_signature.clone(),
                content: output.content.clone(),
                calls: Vec::new(),
                thinking_ms: child_feed_thinking_ms(id),
            });
        }
        let _ = crate::sessions::update_child_session(
            app,
            id,
            &output.content,
            &output.reasoning,
            &output.reasoning_signature,
            rounds,
        );
    }
    Ok(TaskRun {
        text,
        child_session_id,
    })
}

pub(crate) struct TaskRun {
    pub text: String,
    pub child_session_id: Option<String>,
}

fn task_model_choice(app: &AppHandle, scope: &tools::NestedScope) -> (String, String) {
    let parent = (scope.provider_id.clone(), scope.model_id.clone());
    let Some(settings) = crate::load_ui_settings(app) else {
        return parent;
    };
    let Some(model) = settings.get("taskModel") else {
        return parent;
    };
    let provider_id = model
        .get("providerId")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim();
    let model_id = model
        .get("modelId")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim();
    if provider_id.is_empty() || model_id.is_empty() {
        return parent;
    }
    (provider_id.to_string(), model_id.to_string())
}

#[tauri::command]
pub async fn send_chat_message(
    app: AppHandle,
    input: SendChatInput,
    on_chunk: tauri::ipc::Channel<ChatChunk>,
) -> Result<SendChatResult, ChatError> {
    let (_cancel_guard, cancel_flag, cancel_rx) = match input.session_id.clone() {
        Some(id) => {
            let (guard, flag, rx) = crate::CancelHandle::new(crate::cancel_registry(), id);
            (Some(guard), Some(flag), Some(rx))
        }
        None => (None, None, None),
    };
    let (provider, model) = load_provider_model(&app, &input.provider_id, &input.model_id).await?;
    let mut turns = normalize_turns(&input.messages, input.resume_confirmed);
    if let Some(session_id) = input.session_id.as_deref() {
        for turn in &mut turns {
            let _ =
                crate::sessions::hydrate_attachments(&app, Some(session_id), &mut turn.attachments);
        }
    }
    if !last_user_has_input(&turns) {
        return Err(ChatError::EmptyMessage);
    }
    let mut options = input.request.clone();
    if options.effort.is_none() {
        options.effort.clone_from(&input.effort);
    }
    let plan = request_plan(&provider, &model, &options, output_tokens(&model));
    let effort_label = plan
        .reasoning_effort
        .clone()
        .or_else(|| plan.anthropic_effort.clone())
        .or_else(|| plan.gemini_level.clone());
    let system = nonempty_text(input.system.as_deref()).map(str::to_string);
    let registered: std::collections::HashSet<String> = tools::specs()
        .into_iter()
        .map(|spec| spec.name.to_string())
        .collect();
    let tool_names: Vec<String> = input
        .tool_names
        .iter()
        .filter(|name| registered.contains(name.as_str()))
        .cloned()
        .collect();
    let mcp_tools = crate::mcp_client::bound_tools_for_chat(&app).await;
    let call = ChatCall {
        model: &model,
        turns: &turns,
        system: system.as_deref(),
        effort: effort_label.as_deref(),
        max_output: plan.max_output,
        enable_reasoning: plan.enable_reasoning,
        plan: &plan,
        tool_names: &tool_names,
        mcp_tools: &mcp_tools,
        parallelism: tool_parallelism(input.worker_cores),
        allowed_commands: &input.allowed_commands,
        blocked_commands: &input.blocked_commands,
        shell_program: &input.shell_program,
        nested: Some(tools::NestedScope {
            provider_id: input.provider_id.clone(),
            model_id: input.model_id.clone(),
            system: system.clone(),
            tool_names: tool_names.clone(),
            task_depth: 0,
            effort: effort_label.clone(),
            request: options,
            summary_provider_id: input.summary_provider_id.clone().unwrap_or_default(),
            summary_model_id: input.summary_model_id.clone().unwrap_or_default(),
        }),
        question_chunk: None,
        agent_personalities: personality_map(input.agent_personalities.clone()),
        child_session_id: None,
        cancel_flag: cancel_flag.clone(),
    };
    log_chat_config(&provider, &input, &call);
    let send_fut = send_message(
        &app,
        &provider,
        &call,
        Some(&on_chunk),
        input.session_id.as_deref(),
        SendFlags {
            outside_workspace_allowed: input.outside_workspace_allowed,
            resume_confirmed: input.resume_confirmed,
            record_checkpoints: true,
            summary_provider_id: input.summary_provider_id.clone().unwrap_or_default(),
            summary_model_id: input.summary_model_id.clone().unwrap_or_default(),
            limit_data: input.request.limit_provider_data_use,
        },
        input.context_summarize_percent,
    );
    tokio::pin!(send_fut);
    let output = match cancel_rx {
        Some(rx) => {
            tokio::select! {
                biased;
                result = rx => match result {
                    Ok(()) => return Err(ChatError::Cancelled),
                    Err(_) => send_fut.await?,
                },
                output = &mut send_fut => output?,
            }
        }
        None => send_fut.await?,
    };
    Ok(SendChatResult {
        content: output.content,
        reasoning: output.reasoning,
        reasoning_signature: output.reasoning_signature,
        tool_rounds: output.tool_rounds,
        checkpoint_id: output.checkpoint_id,
        files: output.files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_parallelism_defaults_and_clamps() {
        assert_eq!(tool_parallelism(None), 1);
        assert_eq!(tool_parallelism(Some(0)), 1);
        assert_eq!(tool_parallelism(Some(4)), 4);
        assert_eq!(tool_parallelism(Some(10_000)), tools::GLOB_MAX_PARALLELISM);
    }

    #[test]
    fn retryable_response_covers_transient_failures_only() {
        assert!(retryable_response(&ChatError::EmptyResponse));
        assert!(retryable_response(&ChatError::Http("reset".into())));
        assert!(retryable_response(&ChatError::Parse("bad json".into())));
        assert!(retryable_response(&ChatError::ApiStatus {
            status: 429,
            body: "slow down".into(),
        }));
        assert!(retryable_response(&ChatError::ApiStatus {
            status: 503,
            body: "unavailable".into(),
        }));
        assert!(!retryable_response(&ChatError::ApiStatus {
            status: 400,
            body: "bad request".into(),
        }));
        assert!(!retryable_response(&ChatError::Cancelled));
        assert!(!retryable_response(&ChatError::EmptyMessage));
        assert!(!retryable_response(&ChatError::StreamInterrupted(
            "http error: reset".into()
        )));
    }

    #[test]
    fn last_user_has_input_requires_user_content() {
        assert!(!last_user_has_input(&[]));
        assert!(!last_user_has_input(&[user_turn(String::new())]));
        assert!(last_user_has_input(&[user_turn("hi".into())]));
    }

    #[test]
    fn normalize_turns_keeps_user_and_drops_unknown_roles() {
        let turns = normalize_turns(
            &[
                ChatTurn {
                    role: "system".into(),
                    content: "nope".into(),
                    reasoning: None,
                    reasoning_signature: None,
                    attachments: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_result: None,
                },
                ChatTurn {
                    role: "user".into(),
                    content: "hello".into(),
                    reasoning: None,
                    reasoning_signature: None,
                    attachments: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_result: None,
                },
            ],
            false,
        );
        assert_eq!(turns.len(), 1);
        assert!(!turns[0].assistant);
        assert_eq!(turns[0].content, "hello");
        assert!(last_user_has_input(&turns));
    }

    fn chat_turn(
        role: &str,
        content: &str,
        tool_calls: Vec<ChatToolCallTurn>,
        tool_result: Option<ChatToolResultTurn>,
    ) -> ChatTurn {
        ChatTurn {
            role: role.into(),
            content: content.into(),
            reasoning: None,
            reasoning_signature: None,
            attachments: Vec::new(),
            tool_calls,
            tool_result,
        }
    }

    fn call_turn(id: &str, name: &str) -> ChatToolCallTurn {
        ChatToolCallTurn {
            id: id.into(),
            name: name.into(),
            argument: None,
            arguments: None,
            thought_signature: None,
        }
    }

    fn result_turn(id: &str, name: &str, content: &str) -> ChatToolResultTurn {
        ChatToolResultTurn {
            call_id: id.into(),
            name: name.into(),
            content: content.into(),
            image_data: None,
        }
    }

    #[test]
    fn normalize_turns_closes_tool_calls_left_open_by_interrupt() {
        let turns = normalize_turns(
            &[
                chat_turn("user", "read it", Vec::new(), None),
                chat_turn(
                    "assistant",
                    "",
                    vec![call_turn("call_1", "read"), call_turn("call_2", "grep")],
                    None,
                ),
                chat_turn(
                    "user",
                    "",
                    Vec::new(),
                    Some(result_turn("call_1", "read", "file body")),
                ),
                chat_turn("user", "keep going", Vec::new(), None),
            ],
            false,
        );
        assert_eq!(turns.len(), 5);
        assert_eq!(turns[0].content, "read it");
        assert_eq!(turns[1].tool_calls.len(), 2);
        assert_eq!(
            turns[2]
                .tool_result
                .as_ref()
                .map(|item| item.content.as_str()),
            Some("file body")
        );
        assert_eq!(
            turns[3]
                .tool_result
                .as_ref()
                .map(|item| item.call_id.as_str()),
            Some("call_2")
        );
        assert_eq!(
            turns[3]
                .tool_result
                .as_ref()
                .map(|item| item.content.as_str()),
            Some(INTERRUPTED_TOOL_RESULT)
        );
        assert_eq!(turns[4].content, "keep going");
        assert!(last_user_has_input(&turns));
    }

    #[test]
    fn normalize_turns_drops_orphan_tool_results() {
        let turns = normalize_turns(
            &[
                chat_turn(
                    "user",
                    "",
                    Vec::new(),
                    Some(result_turn("call_x", "read", "stale")),
                ),
                chat_turn("user", "hello", Vec::new(), None),
            ],
            false,
        );
        assert_eq!(turns.len(), 1);
        assert!(turns[0].tool_result.is_none());
        assert_eq!(turns[0].content, "hello");
    }

    #[test]
    fn normalize_turns_leaves_trailing_resume_tool_calls_open() {
        let turns = normalize_turns(
            &[
                chat_turn("user", "go", Vec::new(), None),
                chat_turn("assistant", "", vec![call_turn("call_1", "read")], None),
            ],
            true,
        );
        assert_eq!(turns.len(), 2);
        assert!(turns[1].tool_calls.len() == 1);
        assert!(turns[1].tool_result.is_none());
    }

    fn assistant_tool_turn(arguments: &str) -> Turn {
        Turn {
            assistant: true,
            content: "looking".into(),
            reasoning: "think".into(),
            reasoning_signature: String::new(),
            attachments: Vec::new(),
            tool_calls: vec![ModelToolCall {
                id: "call_1".into(),
                name: "read".into(),
                arguments: arguments.into(),
                thought_signature: String::new(),
            }],
            tool_result: None,
        }
    }

    fn assert_object(value: &serde_json::Value, label: &str) {
        assert!(value.is_object(), "{label} must be an object, got {value}");
    }

    #[test]
    fn tool_use_input_is_always_an_object() {
        let samples = [
            r#"{"filePath":"a.ts"}"#,
            "",
            "   ",
            "not-json",
            r#"{"filePath":"#,
            "null",
            "[]",
            "42",
            "true",
            r#""hello""#,
            r#""{\"filePath\":\"a.ts\"}""#,
            r#""\"{\\\"filePath\\\":\\\"a.ts\\\"}\"""#,
        ];
        for raw in samples {
            let turn = assistant_tool_turn(raw);
            let anthropic = anthropic_messages(std::slice::from_ref(&turn));
            let input = &anthropic[0]["content"][2]["input"];
            assert_eq!(anthropic[0]["content"][2]["type"], "tool_use");
            assert_object(input, raw);

            let gemini = gemini_contents(std::slice::from_ref(&turn));
            let args = &gemini[0]["parts"][2]["functionCall"]["args"];
            assert_object(args, raw);

            let openai = openai_messages(None, &[turn]);
            let arguments = openai[0]["tool_calls"][0]["function"]["arguments"]
                .as_str()
                .unwrap_or("");
            let parsed: serde_json::Value = serde_json::from_str(arguments).unwrap_or(json!(null));
            assert_object(&parsed, raw);
        }

        let kept = anthropic_messages(&[assistant_tool_turn(r#"{"filePath":"a.ts"}"#)]);
        assert_eq!(kept[0]["content"][2]["input"]["filePath"], "a.ts");

        let unwrapped = anthropic_messages(&[assistant_tool_turn(r#""{\"filePath\":\"a.ts\"}""#)]);
        assert_eq!(unwrapped[0]["content"][2]["input"]["filePath"], "a.ts");
    }

    #[test]
    fn finish_stream_tools_stores_object_json() {
        let calls = finish_stream_tools(vec![(
            0,
            ToolCallBuilder {
                id: "1".into(),
                name: "read".into(),
                arguments: r#"{"filePath":"#.into(),
                thought_signature: String::new(),
            },
        )]);
        assert_eq!(calls[0].arguments, "{}");

        let calls = finish_stream_tools(vec![(
            0,
            ToolCallBuilder {
                id: "1".into(),
                name: "read".into(),
                arguments: r#""{\"filePath\":\"a.ts\"}""#.into(),
                thought_signature: String::new(),
            },
        )]);
        assert_eq!(calls[0].arguments, r#"{"filePath":"a.ts"}"#);
    }

    #[test]
    fn tool_arguments_json_keeps_path_fallback_for_garbage() {
        assert_eq!(
            tool_arguments_json(tools::READ_TOOL_NAME, Some("src/main.rs"), Some("not-json")),
            r#"{"filePath":"src/main.rs"}"#
        );
        assert_eq!(
            tool_arguments_json(
                tools::READ_TOOL_NAME,
                None,
                Some(r#""{\"filePath\":\"a.ts\"}""#)
            ),
            r#"{"filePath":"a.ts"}"#
        );
    }

    fn user(text: &str) -> Turn {
        user_turn(text.to_string())
    }

    fn tool_round(output: &str) -> Vec<Turn> {
        vec![
            Turn {
                assistant: true,
                content: String::new(),
                reasoning: String::new(),
                reasoning_signature: String::new(),
                attachments: Vec::new(),
                tool_calls: vec![ModelToolCall {
                    id: "1".into(),
                    name: "read".into(),
                    arguments: "{}".into(),
                    thought_signature: String::new(),
                }],
                tool_result: None,
            },
            Turn {
                assistant: false,
                content: String::new(),
                reasoning: String::new(),
                reasoning_signature: String::new(),
                attachments: Vec::new(),
                tool_calls: Vec::new(),
                tool_result: Some(ToolResultTurn {
                    call_id: "1".into(),
                    name: "read".into(),
                    content: output.to_string(),
                    image_png: None,
                    file_name: None,
                    file_mime: None,
                    file_bytes: None,
                }),
            },
        ]
    }

    fn kept_result(name: &str, content: &str) -> Turn {
        Turn {
            assistant: false,
            content: String::new(),
            reasoning: String::new(),
            reasoning_signature: String::new(),
            attachments: Vec::new(),
            tool_calls: Vec::new(),
            tool_result: Some(ToolResultTurn {
                call_id: name.into(),
                name: name.into(),
                content: content.into(),
                image_png: None,
                file_name: None,
                file_mime: None,
                file_bytes: None,
            }),
        }
    }

    #[test]
    fn split_summary_text_breaks_a_transcript_that_does_not_fit() {
        let text = format!("{}\n{}", "a".repeat(50), "b".repeat(50));
        let parts = split_summary_text(&text, 40);
        assert!(parts.len() > 1, "{}", parts.len());
        assert!(parts.iter().all(|part| part.len() <= 40), "{parts:?}");
        assert_eq!(parts.join(""), text);
    }

    #[test]
    fn transcript_omits_tool_bodies() {
        let text = transcript_of(&tool_round("SECRET_FILE"));
        assert!(!text.contains("SECRET_FILE"), "{text}");
        assert!(text.contains("[omitted]"), "{text}");
    }

    #[test]
    fn strip_ordinary_tool_results_keeps_task_and_skill() {
        let mut turns = vec![
            kept_result("read", "file"),
            kept_result("task", "agent report"),
            kept_result("skill", "skill body"),
        ];
        strip_ordinary_tool_results(&mut turns);
        assert_eq!(turns[0].tool_result.as_ref().unwrap().content, "[omitted]");
        assert_eq!(
            turns[1].tool_result.as_ref().unwrap().content,
            "agent report"
        );
        assert_eq!(turns[2].tool_result.as_ref().unwrap().content, "skill body");
        let kept = surviving_tool_text(&turns);
        assert!(kept.contains("agent report"), "{kept}");
        assert!(kept.contains("skill body"), "{kept}");
        assert!(!kept.contains("file"), "{kept}");
    }

    #[test]
    fn compact_cut_keeps_a_newest_turn_that_exceeds_the_tail() {
        let turns = vec![user("goal"), user(&"x".repeat(20_000))];
        assert_eq!(compact_cut(&turns, 100), 1);
    }

    #[test]
    fn cut_under_limit_keeps_the_newest_when_older_turns_blow_the_window() {
        let turns = vec![user("goal"), user(&"x".repeat(20_000)), user("latest")];
        let cut = cut_under_limit(&turns, None, 0, 100);
        assert!(cut > 0, "{cut}");
        assert_eq!(turns[cut].content, "latest");
    }

    #[test]
    fn carried_kept_blocks_survive_the_next_summary() {
        let prior = user(
            "<conversation-summary>\nprose\n</conversation-summary>\n\n<kept name=\"skill\">\nSKILL_SECRET\n</kept>",
        );
        let text = transcript_of(std::slice::from_ref(&prior));
        assert!(text.contains("prose"), "{text}");
        assert!(!text.contains("SKILL_SECRET"), "{text}");
        let turns = vec![prior, kept_result("task", "agent report")];
        let kept = carried_kept_blocks(&turns);
        assert!(kept.contains("SKILL_SECRET"), "{kept}");
        assert!(kept.contains("agent report"), "{kept}");
    }

    #[test]
    fn compact_cut_keeps_a_short_thread() {
        let turns = vec![user("goal"), user("latest")];
        assert_eq!(compact_cut(&turns, 8_000), 0);
    }

    #[test]
    fn compact_cut_drops_old_tool_rounds_that_do_not_fit() {
        let mut turns = vec![user("goal")];
        turns.extend(tool_round(&"x".repeat(20_000)));
        turns.extend(tool_round("recent"));
        let cut = compact_cut(&turns, 2_000);
        assert!(cut > 0, "{cut}");
        assert!(cut < turns.len());
        assert!(turns[cut].assistant && !turns[cut].tool_calls.is_empty());
    }
}
