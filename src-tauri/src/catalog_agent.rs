use std::path::PathBuf;

use serde_json::{json, Value};

use crate::catalog::CatalogEntry;
use crate::providers::Provider;

const ROLE: &str = "\
You are the model catalog updater of k-agent. You update the catalog of one provider from that \
provider's official docs, and you report what you changed.";

const TASK: &str = "\
<task>
Update the model catalog of the provider named below from its official docs.

Follow all rules in <rules>
Use the <sources> so you know which pages to open.
The <catalog> holds the entries this provider has in the catalog right now.
Your output must be:
- One call to update_model_catalog with every entry you add or change
- A short report of the ids you added, the ids you changed with the fields you changed, and \
the pages you could not open
</task>";

const RULES: &str = "\
<rules>
- Every number, flag, modality, and id comes from the official docs of that provider, opened in \
this run. Record the URL next to every change. If the official page cannot be opened, leave that \
provider unchanged.
- Never use models.dev, OpenRouter, blogs, or leaderboards as a source.
- Add a model the official list offers and the catalog lacks.
- Update contextWindow, maxOutputTokens, knowledge, input, output, cost, and the capability \
flags only when the official page states them. Cost is USD per million tokens.
- request.known is true only when an official request example matches a protocol in native. \
Otherwise known is false and native is the provider protocol. Do not copy request from a sibling \
model. Do not invent reasoning, sampling, tiers, or tokenField.
- Add an alias when the official id renamed and the old id must still match. Never delete an id. \
A saved provider model may still use it.
- Change nothing that the official page does not state.
- Send only the fields that changed for an entry that already exists, and every field for a new \
entry.
- Every id starts with the provider prefix. The tool merges by id, never deletes, and refuses an \
id outside the prefix.
- Never edit a file yourself. You have no other tools.
</rules>";

/// The catalog ids of one provider share a prefix, for example `anthropic`.
pub fn catalog_prefix(provider: &Provider) -> Option<String> {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for model in &provider.models {
        let Some(entry) = crate::catalog::bundled_lookup(&model.id) else {
            continue;
        };
        let Some((prefix, _)) = entry.id.split_once('/') else {
            continue;
        };
        *counts.entry(prefix.to_string()).or_insert(0) += 1;
    }
    if let Some((prefix, _)) = counts.into_iter().max_by_key(|(_, count)| *count) {
        return Some(prefix);
    }
    let vendor = vendor_prefix(&provider.base_url)?;
    if crate::catalog::bundled_entries_for_prefix(&vendor).is_empty() {
        return None;
    }
    Some(vendor)
}

/// The catalog prefix of a known vendor host.
fn vendor_prefix(base_url: &str) -> Option<String> {
    let host = host_of(base_url)?;
    let vendor = match host.as_str() {
        "api.openai.com" => "openai",
        "api.anthropic.com" => "anthropic",
        "generativelanguage.googleapis.com" => "google",
        "api.deepseek.com" => "deepseek",
        "api.mistral.ai" => "mistralai",
        "api.x.ai" => "x-ai",
        "api.groq.com" => "groq",
        "api.minimax.io" | "api.minimax.chat" => "minimax",
        _ => return None,
    };
    Some(vendor.to_string())
}

pub fn current_entries(prefix: &str) -> Vec<CatalogEntry> {
    crate::catalog::bundled_entries_for_prefix(prefix)
}

fn entry_summary(entry: &CatalogEntry) -> Value {
    json!({
        "id": entry.id,
        "displayName": entry.display_name,
        "family": entry.family,
        "knowledge": entry.knowledge,
        "contextWindow": entry.context_window,
        "maxOutputTokens": entry.max_output_tokens,
        "input": entry.input,
        "output": entry.output,
        "reasoning": entry.reasoning,
        "toolCall": entry.tool_call,
        "structuredOutput": entry.structured_output,
        "attachment": entry.attachment,
        "attachmentTypes": entry.attachment_types,
        "multimodal": entry.multimodal,
        "effortLevels": entry.effort_levels,
        "cost": entry.cost,
        "request": entry.request,
        "aliases": entry.aliases,
    })
}

fn host_of(base_url: &str) -> Option<String> {
    let rest = base_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(base_url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map(|(_, host)| host).unwrap_or(host);
    if host.is_empty() {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

/// The official pages of a known vendor. An unknown host gets no page.
fn docs_urls(provider: &Provider) -> Vec<&'static str> {
    match host_of(&provider.base_url).as_deref() {
        Some("api.openai.com") => vec![
            "https://platform.openai.com/docs/models",
            "https://platform.openai.com/docs/pricing",
        ],
        Some("api.anthropic.com") => vec![
            "https://platform.claude.com/docs/en/about-claude/models",
            "https://platform.claude.com/docs/en/about-claude/pricing",
        ],
        Some("generativelanguage.googleapis.com") => {
            vec!["https://ai.google.dev/gemini-api/docs/models"]
        }
        Some("api.deepseek.com") => vec!["https://api-docs.deepseek.com/quick_start/pricing"],
        Some("api.mistral.ai") => {
            vec!["https://docs.mistral.ai/getting-started/models/models_overview"]
        }
        Some("api.x.ai") => vec!["https://docs.x.ai/docs/models"],
        Some("api.groq.com") => vec!["https://console.groq.com/docs/models"],
        Some("api.minimax.io") | Some("api.minimax.chat") => {
            vec!["https://platform.minimax.io/docs/guides/models-intro"]
        }
        _ => Vec::new(),
    }
}

pub fn system_prompt(provider: &Provider, prefix: &str, entries: &[CatalogEntry]) -> String {
    let mut out = String::from(ROLE);
    out.push_str("\n\n");
    out.push_str(TASK);
    out.push_str("\n\n");
    out.push_str(RULES);
    out.push_str("\n\n<sources>\n");
    let urls = docs_urls(provider);
    if urls.is_empty() {
        out.push_str(
            "The official pages of this provider are unknown. Find the official models and pricing \
             pages with internet_search and use only the official domain.\n",
        );
    } else {
        for url in urls {
            out.push_str(&format!("- {url}\n"));
        }
    }
    out.push_str("</sources>\n\n<catalog>\n");
    if entries.is_empty() {
        out.push_str("The catalog has no entry for this provider yet.\n");
    } else {
        let summary: Vec<Value> = entries.iter().map(entry_summary).collect();
        let json = serde_json::to_string_pretty(&Value::Array(summary)).unwrap_or_default();
        out.push_str(&json);
        out.push('\n');
    }
    out.push_str("</catalog>\n\n");
    out.push_str(&format!(
        "Update the model catalog of the provider {} ({}). Every id starts with {prefix}/.\n",
        provider.name, provider.id
    ));
    out
}

pub fn user_prompt(provider: &Provider, prefix: &str) -> String {
    format!(
        "The provider is {} ({}). Every catalog id starts with {prefix}/.",
        provider.name, provider.id
    )
}

/// The k-agent checkout the catalog updater may write to.
pub fn source_root() -> Result<PathBuf, String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.to_path_buf());
        }
    }
    for root in roots {
        let mut cursor: &std::path::Path = root.as_path();
        for _ in 0..8 {
            if cursor.join("src-tauri/catalog/models.json").is_file() {
                return Ok(cursor.to_path_buf());
            }
            match cursor.parent() {
                Some(parent) => cursor = parent,
                None => break,
            }
        }
    }
    Err("Run the app from the k-agent checkout.".into())
}
