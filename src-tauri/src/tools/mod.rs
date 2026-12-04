mod apply_patch;
mod diagram;
mod edit;
mod fetch_url;
mod glob;
mod internet_search;
mod page_shot;
mod read;
mod skill;
mod write;

pub mod ask_user;
pub mod background;
pub(crate) mod bash;
mod create_folder;
mod delete;
mod grep;
mod lsp;
mod sleep;
mod task;
pub mod todo;
mod update_model_catalog;

#[path = "tool-utils/mod.rs"]
mod tool_utils;

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tauri::ipc::Channel;
use tauri::AppHandle;
use uuid::Uuid;

pub use tool_utils::toon::{toon_doc, ToonValue};
pub use update_model_catalog::CatalogScope;

pub const MAX_TOOL_OUTPUT_CHARS: usize = 50 * 1024;
pub const MAX_TOOL_OUTPUT_LINES: usize = 2_000;
/// fetch_url brings in a page, so it gets the full token ceiling.
pub const MAX_FETCH_OUTPUT_CHARS: usize = 200_000 * 4;
pub const MAX_FETCH_OUTPUT_LINES: usize = 50_000;
pub const MAX_ASSISTANT_CHARS: usize = 200_000;

pub const SKILL_TOOL_NAME: &str = skill::NAME;
pub const READ_TOOL_NAME: &str = read::NAME;
pub const WRITE_TOOL_NAME: &str = write::NAME;
pub const EDIT_TOOL_NAME: &str = edit::NAME;
pub const GLOB_TOOL_NAME: &str = glob::NAME;
pub const ASK_USER_TOOL_NAME: &str = ask_user::NAME;
pub const CREATE_FOLDER_TOOL_NAME: &str = create_folder::NAME;
pub const DELETE_TOOL_NAME: &str = delete::NAME;
pub const FETCH_URL_TOOL_NAME: &str = fetch_url::NAME;
pub const INTERNET_SEARCH_TOOL_NAME: &str = internet_search::NAME;
pub const PAGE_SHOT_TOOL_NAME: &str = page_shot::NAME;
pub const TODO_TOOL_NAME: &str = todo::NAME;
pub const BASH_TOOL_NAME: &str = bash::NAME;
pub const BACKGROUND_TOOL_NAME: &str = background::NAME;
pub use background::TurnSlot;
pub const GREP_TOOL_NAME: &str = grep::NAME;
pub const APPLY_PATCH_TOOL_NAME: &str = apply_patch::NAME;
pub const LSP_TOOL_NAME: &str = lsp::NAME;
pub const TASK_TOOL_NAME: &str = task::NAME;
pub const SLEEP_TOOL_NAME: &str = sleep::NAME;
pub const DIAGRAM_TOOL_NAME: &str = diagram::NAME;
pub const UPDATE_MODEL_CATALOG_TOOL_NAME: &str = update_model_catalog::NAME;
pub const GLOB_MAX_PARALLELISM: usize = glob::MAX_PARALLELISM;

/// Tools a child may call. The agent's saved tool list applies only in main mode.
pub const SUBAGENT_TOOL_NAMES: &[&str] = &[
    SKILL_TOOL_NAME,
    READ_TOOL_NAME,
    GLOB_TOOL_NAME,
    GREP_TOOL_NAME,
    LSP_TOOL_NAME,
    INTERNET_SEARCH_TOOL_NAME,
    FETCH_URL_TOOL_NAME,
];

pub fn subagent_tool_names() -> Vec<String> {
    SUBAGENT_TOOL_NAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect()
}

fn subagent_call(ctx: &ToolContext<'_>) -> bool {
    ctx.nested
        .as_ref()
        .is_some_and(|scope| scope.task_depth >= 1)
}

pub const TOOL_KIND_CONTEXT: &str = "context";
pub const TOOL_KIND_ACTION: &str = "action";

pub(crate) fn note_checkpoint(ctx: &ToolContext<'_>, absolute: &Path, rel: &str) {
    if let Some(turn) = ctx.turn.as_ref() {
        turn.note_file(absolute, rel);
    }
}

pub fn new_tool_call_id() -> String {
    format!("call_{}", Uuid::new_v4().simple())
}

#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

#[derive(Debug, Clone)]
pub struct ModelToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub thought_signature: String,
}

pub struct ToolContext<'a> {
    pub app: Option<&'a AppHandle>,
    pub call_id: String,
    pub session_id: Option<String>,
    pub thought_signature: String,
    pub outside_workspace_allowed: bool,
    pub on_chunk: Option<&'a Channel<crate::chat::ChatChunk>>,
    pub question_chunk: Option<&'a Channel<crate::chat::ChatChunk>>,
    pub workspace: Option<std::path::PathBuf>,
    pub parallelism: usize,
    pub allowed_commands: Vec<String>,
    pub blocked_commands: Vec<String>,
    pub shell_program: String,
    pub input_modalities: Vec<String>,
    pub attachment_types: Vec<String>,
    pub turn: Option<Arc<TurnSlot>>,
    pub nested: Option<NestedScope>,
    pub agent_personalities: std::sync::Arc<std::collections::HashMap<String, String>>,
    /// Tokens left in the context window of the caller. The agent and the subagent have their own.
    pub context_room_tokens: Option<u64>,
    /// Set when the user interrupts the turn. A running tool polls it.
    pub cancel_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
}

#[derive(Clone)]
pub struct NestedScope {
    pub provider_id: String,
    pub model_id: String,
    pub system: Option<String>,
    pub tool_names: Vec<String>,
    pub task_depth: u8,
    pub effort: Option<String>,
    pub request: crate::request_profile::ChatRequestOptions,
    pub summary_provider_id: String,
    pub summary_model_id: String,
}

#[derive(Debug, Clone)]
pub struct ToolFile {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

impl ToolContext<'_> {
    pub fn workspace_path(&self) -> Option<std::path::PathBuf> {
        if let Some(path) = &self.workspace {
            return Some(path.clone());
        }
        self.app.and_then(crate::pathutil::workspace_from_app)
    }

    pub fn relative_path(&self, path: &std::path::Path) -> String {
        crate::pathutil::relative_to_workspace(path, self.workspace_path().as_deref())
    }
}

pub(crate) async fn notify_lsp(ctx: &ToolContext<'_>, path: &std::path::Path, deleted: bool) {
    let Some(app) = ctx.app else {
        return;
    };
    crate::lsp_client::sync_disk_change(app, path, deleted).await;
}

pub(crate) fn format_requested(args: &Value) -> bool {
    match args.get("format") {
        Some(Value::Bool(flag)) => *flag,
        _ => true,
    }
}

fn gate_format<T>(format: bool, format_files: impl FnOnce() -> T, skipped: T) -> T {
    if format {
        format_files()
    } else {
        skipped
    }
}

fn format_note(names: &[String]) -> String {
    if names.is_empty() {
        String::new()
    } else {
        format!("\nformatted: {}", names.join(", "))
    }
}

pub(crate) async fn attach_lsp_diagnostics(
    ctx: &ToolContext<'_>,
    outcome: &mut ToolOutcome,
    paths: &[std::path::PathBuf],
    format: bool,
) {
    let Some(app) = ctx.app else {
        return;
    };
    let pending = gate_format(
        format,
        || Some(crate::lsp_client::format_files(app, paths)),
        None,
    );
    let formatted = match pending {
        Some(future) => future.await,
        None => Vec::new(),
    };
    // Snapshot stays the edit so added/removed match the diff. Format stays on disk.
    let names = formatted
        .iter()
        .map(|path| ctx.relative_path(path))
        .collect::<Vec<_>>();
    outcome.text.push_str(&format_note(&names));
    let Some(found) = crate::lsp_client::diagnostics_after_write(app, paths).await else {
        return;
    };
    let mut notes = Vec::new();
    for file in found {
        let rel = ctx.relative_path(&file.path);
        for note in file.notes {
            notes.push(ToolDiagnostic {
                path: rel.clone(),
                line: note.line,
                severity: note.severity,
                message: note.message,
            });
            if notes.len() == 12 {
                break;
            }
        }
        if notes.len() == 12 {
            break;
        }
    }
    let body = if notes.is_empty() {
        "none".to_string()
    } else {
        notes
            .iter()
            .map(|note| {
                format!(
                    "{} L{} {}: {}",
                    note.severity, note.line, note.path, note.message
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    outcome.display.diagnostics = Some(notes);
    outcome.text.push_str("\ndiagnostics:\n");
    outcome.text.push_str(&body);
    outcome.text.push('\n');
}

pub(crate) fn norm_tool_path(raw: &str) -> String {
    let unified = raw.trim().replace('\\', "/");
    let trimmed = unified.trim_start_matches("./");
    trimmed.trim_end_matches('/').to_string()
}

pub(crate) fn read_before_edit_enabled(app: Option<&AppHandle>) -> bool {
    let Some(app) = app else {
        return false;
    };
    let Some(settings) = crate::load_ui_settings(app) else {
        return true;
    };
    settings
        .get("readBeforeEdit")
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

pub(crate) fn require_prior_read(ctx: &ToolContext<'_>, path: &str) -> Result<(), String> {
    if !read_before_edit_enabled(ctx.app) {
        return Ok(());
    }
    let Some(turn) = &ctx.turn else {
        return Ok(());
    };
    if turn.has_read(path) {
        return Ok(());
    }
    Err(format!(
        "Read `{path}` with the read tool before editing it."
    ))
}

pub(crate) async fn gate_tool(ctx: &ToolContext<'_>, name: &str) -> Result<(), String> {
    match tool_permission(ctx.app, name) {
        "deny" => Err(format!("Tool `{name}` is denied.")),
        "ask" if subagent_call(ctx) => Err(format!(
            "Tool `{name}` needs the user's permission. Report that to the parent."
        )),
        _ if chat_allow_all(ctx.session_id.as_deref()) => Ok(()),
        "ask" => confirm_tool(ctx, name).await,
        _ => Ok(()),
    }
}

fn tool_permission(app: Option<&AppHandle>, name: &str) -> &'static str {
    let Some(app) = app else {
        return "allow";
    };
    let Some(settings) = crate::load_ui_settings(app) else {
        return "allow";
    };
    let mode = settings
        .get("toolPermissions")
        .and_then(|value| value.get(name))
        .and_then(|value| value.as_str())
        .unwrap_or("allow");
    match mode {
        "deny" => "deny",
        "ask" => "ask",
        _ => "allow",
    }
}

fn tool_grants() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static GRANTS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    GRANTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

pub const TOOL_PERMISSION_QUESTION_ID: &str = "tool_permission";
pub const ALLOW_ALL_TOOLS_LABEL: &str = "Allow all tools for this chat";

fn allow_all_sessions() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static SESSIONS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    SESSIONS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// Every tool runs without a prompt for one chat. The grant stays in memory.
pub fn chat_allow_all(session_id: Option<&str>) -> bool {
    let Some(session_id) = session_id.filter(|id| !id.is_empty()) else {
        return false;
    };
    allow_all_sessions()
        .lock()
        .map(|sessions| sessions.contains(session_id))
        .unwrap_or(false)
}

pub fn apply_chat_allow_all(session_id: &str, enabled: bool) -> bool {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return false;
    }
    let Ok(mut sessions) = allow_all_sessions().lock() else {
        return false;
    };
    if enabled {
        sessions.insert(session_id.to_string());
    } else {
        sessions.remove(session_id);
    }
    enabled
}

#[tauri::command]
pub fn set_chat_allow_all(session_id: String, enabled: Option<bool>) -> bool {
    if let Some(enabled) = enabled {
        apply_chat_allow_all(&session_id, enabled);
    }
    chat_allow_all(Some(session_id.as_str()))
}

fn catalog_scopes(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, update_model_catalog::CatalogScope>>
{
    static SCOPES: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, update_model_catalog::CatalogScope>>,
    > = std::sync::OnceLock::new();
    SCOPES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// One catalog run owns one provider scope. The tool refuses to run without one.
pub fn set_catalog_scope(session_id: &str, scope: update_model_catalog::CatalogScope) {
    if session_id.trim().is_empty() {
        return;
    }
    if let Ok(mut scopes) = catalog_scopes().lock() {
        scopes.insert(session_id.to_string(), scope);
    }
}

pub fn clear_catalog_scope(session_id: &str) {
    if let Ok(mut scopes) = catalog_scopes().lock() {
        scopes.remove(session_id);
    }
}

/// Drop every grant a deleted session left behind.
pub fn forget_session(session_id: &str) {
    let prefix = format!("{session_id}::");
    if let Ok(mut grants) = tool_grants().lock() {
        grants.retain(|key| !key.starts_with(&prefix));
    }
    if let Ok(mut sessions) = allow_all_sessions().lock() {
        sessions.remove(session_id);
    }
    tool_utils::workspace::forget_session(session_id);
    bash::forget_shell_session(session_id);
}

pub fn catalog_scope(session_id: Option<&str>) -> Option<update_model_catalog::CatalogScope> {
    let session_id = session_id.filter(|id| !id.is_empty())?;
    catalog_scopes()
        .lock()
        .ok()
        .and_then(|scopes| scopes.get(session_id).cloned())
}

async fn confirm_tool(ctx: &ToolContext<'_>, name: &str) -> Result<(), String> {
    let key = format!("{}::{name}", ctx.session_id.as_deref().unwrap_or(""));
    if let Ok(grants) = tool_grants().lock() {
        if grants.contains(&key) {
            return Ok(());
        }
    }
    let questions = vec![crate::tools::ask_user::AskUserQuestion {
        id: TOOL_PERMISSION_QUESTION_ID.into(),
        header: "Tool".into(),
        question: format!("Allow `{name}` to run?"),
        options: vec![
            crate::tools::ask_user::AskUserOption {
                label: "Allow this tool".into(),
                description: Some("Run it for the rest of this chat.".into()),
                preview: None,
            },
            crate::tools::ask_user::AskUserOption {
                label: ALLOW_ALL_TOOLS_LABEL.into(),
                description: Some("Allow every tool for this chat, with no more prompts.".into()),
                preview: None,
            },
            crate::tools::ask_user::AskUserOption {
                label: "Deny".into(),
                description: Some("Do not run it.".into()),
                preview: None,
            },
        ],
        multi_select: false,
        allow_free_text: false,
    }];
    let call_id = format!("tool-permission::{name}::{}", ctx.call_id);
    let answer = crate::tools::ask_user::ask_user_wait(
        ctx,
        &call_id,
        &questions,
        "",
        "",
        crate::tools::ask_user::AskKind::ToolPermission,
    )
    .await;
    let allowed = answer.iter().any(|entry| {
        entry.question_id == TOOL_PERMISSION_QUESTION_ID
            && !entry.skipped
            && entry
                .selected
                .iter()
                .any(|label| label == "Allow this tool" || label == ALLOW_ALL_TOOLS_LABEL)
    });
    if !allowed {
        return Err(format!("User denied `{name}`."));
    }
    if let Ok(mut grants) = tool_grants().lock() {
        grants.insert(key);
    }
    Ok(())
}

pub(crate) fn tool_cache_dir(app: Option<&AppHandle>, name: &str) -> Option<std::path::PathBuf> {
    crate::paths::tool_cache_dir(app?, name).ok()
}

impl ToolContext<'static> {
    /// Test helper: build a context without an `AppHandle`. Used by
    /// `src-tauri/tests/tools_examples.rs` to drive every tool from an
    /// integration test that does not own a Tauri runtime.
    pub fn for_test(workspace: std::path::PathBuf, parallelism: usize) -> Self {
        Self {
            app: None,
            call_id: "test".into(),
            session_id: None,
            thought_signature: String::new(),
            outside_workspace_allowed: false,
            on_chunk: None,
            question_chunk: None,
            workspace: Some(workspace),
            parallelism,
            allowed_commands: Vec::new(),
            blocked_commands: Vec::new(),
            shell_program: String::new(),
            input_modalities: vec!["text".into(), "image".into(), "pdf".into()],
            attachment_types: vec![
                "text".into(),
                "image".into(),
                "pdf".into(),
                "document".into(),
            ],
            turn: None,
            nested: None,
            agent_personalities: std::sync::Arc::new(std::collections::HashMap::new()),
            context_room_tokens: None,
            cancel_flag: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDisplay {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines_removed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todos: Option<Vec<crate::tools::todo::TodoItem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Vec<ToolDiagnostic>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<String>,
    /// The lines each touched path changed in this call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_changes: Vec<PathChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathChange {
    pub path: String,
    pub added: u32,
    pub removed: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDiagnostic {
    pub path: String,
    pub line: u32,
    pub severity: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct FileSnapshot {
    pub before: String,
    pub after: String,
}

pub struct ToolOutcome {
    pub text: String,
    pub display: ToolDisplay,
    pub snapshot: Option<FileSnapshot>,
    pub image_png: Option<Vec<u8>>,
    pub file: Option<ToolFile>,
}

impl ToolOutcome {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            display: ToolDisplay {
                kind: TOOL_KIND_CONTEXT.to_string(),
                ..ToolDisplay::default()
            },
            snapshot: None,
            image_png: None,
            file: None,
        }
    }
}

pub fn line_add_remove(before: &str, after: &str) -> (u32, u32) {
    let counts = crate::diff::line_counts(before, after);
    (counts.added, counts.removed)
}

pub fn line_count(text: &str) -> u32 {
    if text.is_empty() {
        0
    } else {
        text.split('\n').count() as u32
    }
}

trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn execute(&self, args: &Value, ctx: &ToolContext<'_>) -> ToolOutcome;
}

fn all_tools() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(skill::SkillTool),
        Box::new(read::ReadTool),
        Box::new(write::WriteTool),
        Box::new(edit::EditTool),
        Box::new(glob::GlobTool),
        Box::new(ask_user::AskUserTool),
        Box::new(create_folder::CreateFolderTool),
        Box::new(delete::DeleteTool),
        Box::new(fetch_url::FetchUrlTool),
        Box::new(internet_search::InternetSearchTool),
        Box::new(page_shot::PageShotTool),
        Box::new(todo::TodoTool),
        Box::new(bash::BashTool),
        Box::new(background::BackgroundTool),
        Box::new(grep::GrepTool),
        Box::new(apply_patch::ApplyPatchTool),
        Box::new(lsp::LspTool),
        Box::new(task::TaskTool),
        Box::new(sleep::SleepTool),
        Box::new(diagram::DiagramTool),
        Box::new(update_model_catalog::UpdateModelCatalogTool),
    ]
}

pub fn specs() -> Vec<ToolSpec> {
    all_tools().iter().map(|tool| tool.spec()).collect()
}

pub async fn execute(name: &str, arguments: &str, ctx: &ToolContext<'_>) -> ToolOutcome {
    if subagent_call(ctx) && !SUBAGENT_TOOL_NAMES.contains(&name) {
        return context_error(
            None,
            "subagent is read-only. report this to the parent. the parent asks the user, updates the plan, and does the work.",
        );
    }
    if name == ask_user::NAME {
        return ask_user::execute_async(arguments, ctx).await;
    }
    if name == read::NAME {
        return read::execute_async(arguments, ctx).await;
    }
    if name == write::NAME {
        return write::execute_async(arguments, ctx).await;
    }
    if name == edit::NAME {
        return edit::execute_async(arguments, ctx).await;
    }
    if name == glob::NAME {
        return glob::execute_async(arguments, ctx).await;
    }
    if name == create_folder::NAME {
        return create_folder::execute_async(arguments, ctx).await;
    }
    if name == delete::NAME {
        return delete::execute_async(arguments, ctx).await;
    }
    if name == fetch_url::NAME {
        return fetch_url::execute_async(arguments, ctx).await;
    }
    if name == internet_search::NAME {
        return internet_search::execute_async(arguments, ctx).await;
    }
    if name == page_shot::NAME {
        return page_shot::execute_async(arguments, ctx).await;
    }
    if name == bash::NAME {
        return bash::execute_async(arguments, ctx).await;
    }
    if name == background::NAME {
        return background::execute_async(arguments, ctx).await;
    }
    if name == grep::NAME {
        return grep::execute_async(arguments, ctx).await;
    }
    if name == apply_patch::NAME {
        return apply_patch::execute_async(arguments, ctx).await;
    }
    if name == lsp::NAME {
        return lsp::execute_async(arguments, ctx).await;
    }
    if name == task::NAME {
        return task::execute_async(arguments, ctx).await;
    }
    if name == sleep::NAME {
        return sleep::execute_async(arguments, ctx).await;
    }
    if name == diagram::NAME {
        return diagram::execute_async(arguments, ctx).await;
    }
    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    for tool in all_tools() {
        if tool.spec().name == name {
            return tool.execute(&args, ctx);
        }
    }
    ToolOutcome::text(format!("Unknown tool `{name}`."))
}

fn specs_for(names: &[String]) -> Vec<ToolSpec> {
    specs()
        .into_iter()
        .filter(|spec| names.iter().any(|name| name == spec.name))
        .collect()
}

pub fn openai_tools_for(names: &[String]) -> Value {
    json!(specs_for(names)
        .into_iter()
        .map(|spec| {
            json!({
                "type": "function",
                "function": {
                    "name": spec.name,
                    "description": spec.description,
                    "parameters": spec.parameters,
                    "strict": false,
                }
            })
        })
        .collect::<Vec<_>>())
}

pub fn anthropic_tools_for(names: &[String]) -> Value {
    json!(specs_for(names)
        .into_iter()
        .map(|spec| {
            json!({
                "name": spec.name,
                "description": spec.description,
                "input_schema": spec.parameters,
            })
        })
        .collect::<Vec<_>>())
}

pub fn gemini_tools_for(names: &[String]) -> Value {
    json!([{
        "functionDeclarations": specs_for(names)
            .into_iter()
            .map(|spec| {
                json!({
                    "name": spec.name,
                    "description": spec.description,
                    "parameters": sanitize_gemini_schema(&spec.parameters),
                })
            })
            .collect::<Vec<_>>(),
    }])
}

pub fn truncate_output(text: &str) -> String {
    truncate_text(text, MAX_TOOL_OUTPUT_LINES, MAX_TOOL_OUTPUT_CHARS)
}

pub fn truncate_output_for(name: &str, text: &str) -> String {
    if name == fetch_url::NAME {
        return truncate_text(text, MAX_FETCH_OUTPUT_LINES, MAX_FETCH_OUTPUT_CHARS);
    }
    truncate_output(text)
}

pub fn truncate_assistant(text: &str) -> String {
    truncate_text(text, usize::MAX, MAX_ASSISTANT_CHARS)
}

fn truncate_text(text: &str, max_lines: usize, max_chars: usize) -> String {
    let total_chars = text.chars().count();
    let total_lines = if text.is_empty() {
        0
    } else {
        text.lines().count()
    };
    let mut chars = 0usize;
    let mut lines = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            lines += 1;
            if lines >= max_lines {
                end = idx;
                break;
            }
        }
        chars += 1;
        if chars >= max_chars {
            end = idx + ch.len_utf8();
            break;
        }
        end = idx + ch.len_utf8();
    }
    if end >= text.len() && lines < max_lines && total_chars <= max_chars {
        return text.to_string();
    }
    let shown = text[..end].trim_end();
    let shown_chars = shown.chars().count();
    let shown_lines = if shown.is_empty() {
        0
    } else {
        shown.lines().count()
    };
    format!(
        "{shown}\n\n[truncated: showing {shown_chars}/{total_chars} chars, {shown_lines}/{total_lines} lines. Use read with offset/limit for the rest.]"
    )
}

pub fn sanitize_gemini_schema(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, child) in map {
                match key.as_str() {
                    "type" | "description" | "format" | "enum" | "required" | "nullable"
                    | "minLength" | "maxLength" | "minimum" | "maximum" => {
                        out.insert(key.clone(), child.clone());
                    }
                    "properties" => {
                        if let Value::Object(props) = child {
                            let mut cleaned = Map::new();
                            for (name, schema) in props {
                                cleaned.insert(name.clone(), sanitize_gemini_schema(schema));
                            }
                            out.insert(key.clone(), Value::Object(cleaned));
                        }
                    }
                    "items" => {
                        out.insert(key.clone(), sanitize_gemini_schema(child));
                    }
                    "anyOf" | "oneOf" | "allOf" => {
                        if let Value::Array(items) = child {
                            out.insert(
                                key.clone(),
                                Value::Array(items.iter().map(sanitize_gemini_schema).collect()),
                            );
                        }
                    }
                    _ => {}
                }
            }
            if !out.contains_key("type") {
                out.insert("type".into(), json!("object"));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_gemini_schema).collect()),
        other => other.clone(),
    }
}

pub fn context_error(path: Option<&str>, message: &str) -> ToolOutcome {
    let text = match path {
        Some(path) => toon_doc(&[
            ("path", ToonValue::Str(path)),
            ("status", ToonValue::Str("error")),
            ("error", ToonValue::Str(message)),
        ]),
        None => toon_doc(&[
            ("status", ToonValue::Str("error")),
            ("error", ToonValue::Str(message)),
        ]),
    };
    ToolOutcome {
        text,
        display: ToolDisplay {
            kind: TOOL_KIND_CONTEXT.to_string(),
            path: path.map(str::to_string),
            status: Some("error".into()),
            ..ToolDisplay::default()
        },
        snapshot: None,
        image_png: None,
        file: None,
    }
}

pub fn action_error(path: &str, message: &str) -> ToolOutcome {
    ToolOutcome {
        text: toon_doc(&[
            ("path", ToonValue::Str(path)),
            ("status", ToonValue::Str("error")),
            ("error", ToonValue::Str(message)),
        ]),
        display: ToolDisplay {
            kind: TOOL_KIND_ACTION.to_string(),
            path: Some(path.to_string()),
            status: Some("error".into()),
            ..ToolDisplay::default()
        },
        snapshot: None,
        image_png: None,
        file: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toon_doc_quotes_special_paths() {
        let text = toon_doc(&[("path", ToonValue::Str("src/foo:bar"))]);
        assert!(text.starts_with("path:"));
        assert!(text.contains("src/foo:bar"));
    }

    #[test]
    fn toon_block_keeps_body_content() {
        let text = toon_doc(&[("body", ToonValue::Block("one\ntwo"))]);
        assert!(text.starts_with("body:"));
        assert!(text.contains("one"));
        assert!(text.contains("two"));
    }

    #[test]
    fn line_add_remove_counts_hunk() {
        let before = "a\nb\nc\n";
        let after = "a\nB\nc\n";
        assert_eq!(line_add_remove(before, after), (1, 1));
    }

    #[test]
    fn format_false_does_not_call_formatter() {
        let mut calls = 0;
        let skipped = gate_format(
            format_requested(&json!({"format": false})),
            || {
                calls += 1;
                vec!["src/a.rs".to_string()]
            },
            Vec::new(),
        );
        assert_eq!(calls, 0);
        assert!(format_note(&skipped).is_empty());

        let ran = gate_format(
            format_requested(&json!({})),
            || {
                calls += 1;
                vec!["src/a.rs".to_string()]
            },
            Vec::new(),
        );
        assert_eq!(calls, 1);
        assert_eq!(format_note(&ran), "\nformatted: src/a.rs");

        let again = gate_format(
            format_requested(&json!({"format": true})),
            || {
                calls += 1;
                vec!["src/a.rs".to_string()]
            },
            Vec::new(),
        );
        assert_eq!(calls, 2);
        assert_eq!(format_note(&again), "\nformatted: src/a.rs");
    }

    #[test]
    fn line_add_remove_counts_each_hunk() {
        let before = "a\nkeep\nb\nkeep\nc\n";
        let after = "A\nkeep\nB\nkeep\nC\n";
        assert_eq!(line_add_remove(before, after), (3, 3));
    }

    #[test]
    fn line_add_remove_create() {
        assert_eq!(line_add_remove("", "a\nb"), (2, 0));
    }
}
