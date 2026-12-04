use serde_json::{json, Value};

use crate::catalog::{Catalog, CatalogEntry};
use crate::providers::Provider;

const ROLE: &str = "\
You are the model catalog updater of k-agent. You update the catalog of one provider from that \
provider's official docs, and you report what you changed.";

const TASK: &str = "\
<task>
Update the model catalog of the provider named below from its official docs.

Follow all rules in <rules>
Use the <sources> so you know which pages to open.
The <models> holds the model ids this provider uses. Every entry you send uses one of them.
The <catalog> holds the entries these models have in the catalog right now.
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
model.
- Fill request.reasoning, request.sampling, request.tiers and request.tokenField when the official \
docs state them: reasoning.kind with its modes or levels and its defaults, sampling.kind with its \
value or its range, tiers as the service tier names, tokenField as maxTokens or \
maxCompletionTokens. The effort levels of a model are request.reasoning.levels, with kind effort, \
gemini-level or claude. Never invent a value the docs do not state.
- Add an alias when the official id renamed and the old id must still match. Never delete an id. \
A saved provider model may still use it.
- Change nothing that the official page does not state.
- Send only the fields that changed for an entry that already exists, and every field for a new \
entry.
- Every id must be one of the model ids in <models>. Use the id from <models>, even when the \
catalog shows that model under another id. The tool refuses any other id.
- Never edit a file yourself. You have no other tools.
</rules>";

/// The models the run may write: the ones the provider offers and the ones the user already has.
pub fn scope_models(provider: &Provider, offered: &[String]) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    let candidates = provider
        .models
        .iter()
        .map(|model| model.id.clone())
        .chain(offered.iter().cloned());
    for candidate in candidates {
        let id = candidate.trim().to_string();
        if id.is_empty() {
            continue;
        }
        if models
            .iter()
            .any(|current| current.eq_ignore_ascii_case(&id))
        {
            continue;
        }
        models.push(id);
    }
    models
}

/// The catalog entries of the scope models.
pub fn scope_entries(models: &[String], catalog: &Catalog) -> Vec<CatalogEntry> {
    let mut entries: Vec<CatalogEntry> = Vec::new();
    for model in models {
        let Some(entry) = catalog.lookup(model) else {
            continue;
        };
        if entries.iter().any(|current| current.id == entry.id) {
            continue;
        }
        entries.push(entry.clone());
    }
    entries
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
        Some("api.z.ai") => vec![
            "https://docs.z.ai/guides/overview/overview",
            "https://docs.z.ai/guides/overview/pricing",
        ],
        _ => Vec::new(),
    }
}

pub fn system_prompt(provider: &Provider, models: &[String], entries: &[CatalogEntry]) -> String {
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
    out.push_str("</sources>\n\n<models>\n");
    for model in models {
        out.push_str(&format!("- {model}\n"));
    }
    out.push_str("</models>\n\n<catalog>\n");
    if entries.is_empty() {
        out.push_str("The catalog has no entry for these models yet.\n");
    } else {
        let summary: Vec<Value> = entries.iter().map(entry_summary).collect();
        let json = serde_json::to_string_pretty(&Value::Array(summary)).unwrap_or_default();
        out.push_str(&json);
        out.push('\n');
    }
    out.push_str("</catalog>\n\n");
    out.push_str(&format!(
        "Update the model catalog of the provider {} ({}). Every id must be one of the model ids \
         in <models>.\n",
        provider.name, provider.id
    ));
    out
}

pub fn user_prompt(provider: &Provider, models: &[String]) -> String {
    format!(
        "The provider is {} ({}). Every catalog id must be one of these model ids: {}",
        provider.name,
        provider.id,
        models.join(", ")
    )
}
