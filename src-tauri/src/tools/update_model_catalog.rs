use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::tool_utils::files::write_atomic;
use super::{Tool, ToolContext, ToolDisplay, ToolOutcome, ToolSpec, ToonValue, TOOL_KIND_ACTION};
use crate::catalog::{merge_entry, CatalogEntry};

pub const NAME: &str = "update_model_catalog";

const DESCRIPTION: &str = "Update the model catalog of one provider. Merges the given entries into the user catalog of the provider, so the app knows the real limits, prices and flags of those models. Entries are matched by id. Nothing is deleted.";

const MAX_ENTRIES: usize = 200;

/// The provider and the models one catalog run may touch.
#[derive(Clone, Debug)]
pub struct CatalogScope {
    pub provider_id: String,
    pub models: Vec<String>,
    pub entries: Vec<CatalogEntry>,
    pub catalog_path: PathBuf,
}

pub struct UpdateModelCatalogTool;

impl Tool for UpdateModelCatalogTool {
    fn spec(&self) -> ToolSpec {
        let reasoning = json!({
            "type": "object",
            "description": "How the model exposes thinking. `kind` picks the shape.",
            "properties": {
                "kind": { "type": "string", "enum": ["unsupported", "unknown", "thinking", "effort", "gemini-level", "gemini-budget", "anthropic-extended", "claude"] },
                "modes": { "type": "array", "items": { "type": "string" }, "description": "thinking and gemini-budget." },
                "defaultMode": { "type": "string" },
                "lockedOn": { "type": "boolean" },
                "anthropicDefaultMode": { "type": "string" },
                "levels": { "type": "array", "items": { "type": "string" }, "description": "effort, gemini-level and claude." },
                "defaultLevel": { "type": "string" },
                "thinkingModes": { "type": "array", "items": { "type": "string" }, "description": "claude." },
                "defaultThinking": { "type": "string" },
                "defaultOn": { "type": "boolean", "description": "anthropic-extended." },
                "interleaved": { "type": "boolean", "description": "anthropic-extended." }
            },
            "required": ["kind"]
        });
        let sampling = json!({
            "type": "object",
            "description": "Temperature contract. `kind` picks the shape.",
            "properties": {
                "kind": { "type": "string", "enum": ["fixed", "range"] },
                "value": { "type": "number", "description": "fixed." },
                "min": { "type": "number", "description": "range." },
                "max": { "type": "number", "description": "range." },
                "defaultValue": { "type": "number", "description": "range." }
            },
            "required": ["kind"]
        });
        ToolSpec {
            name: NAME,
            description: DESCRIPTION,
            parameters: json!({
                "type": "object",
                "properties": {
                    "models": {
                        "type": "array",
                        "maxItems": MAX_ENTRIES,
                        "description": "Catalog entries to add or to update for this provider.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string", "description": "Catalog id. It must be one of the model ids of the provider." },
                                "displayName": { "type": "string" },
                                "family": { "type": "string" },
                                "knowledge": { "type": "string" },
                                "contextWindow": { "type": "number" },
                                "maxOutputTokens": { "type": "number" },
                                "input": { "type": "array", "items": { "type": "string" } },
                                "output": { "type": "array", "items": { "type": "string" } },
                                "reasoning": { "type": "boolean" },
                                "toolCall": { "type": "boolean" },
                                "structuredOutput": { "type": "boolean" },
                                "attachment": { "type": "boolean" },
                                "attachmentTypes": { "type": "array", "items": { "type": "string" } },
                                "multimodal": { "type": "boolean" },
                                "effortLevels": { "type": "array", "items": { "type": "string" } },
                                "request": {
                                    "type": "object",
                                    "description": "Wire contract. `known` and `native` are required for a new model.",
                                    "properties": {
                                        "known": { "type": "boolean" },
                                        "native": { "type": "array", "items": { "type": "string" } },
                                        "reasoning": reasoning,
                                        "sampling": sampling,
                                        "tokenField": { "type": "string", "enum": ["maxTokens", "maxCompletionTokens"] },
                                        "tiers": { "type": "array", "items": { "type": "string" }, "description": "Service tiers the model accepts." },
                                        "tierMayReject": { "type": "boolean" },
                                        "reasoningSplitOpenai": { "type": "boolean" },
                                        "opus5DisableLimit": { "type": "boolean" },
                                        "geminiTopP": { "type": "boolean" }
                                    }
                                },
                                "cost": {
                                    "type": "object",
                                    "description": "USD per million tokens.",
                                    "properties": {
                                        "input": { "type": "number" },
                                        "output": { "type": "number" },
                                        "cacheRead": { "type": "number" },
                                        "cacheWrite": { "type": "number" }
                                    }
                                },
                                "aliases": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["id"]
                        }
                    }
                },
                "required": ["models"]
            }),
        }
    }

    fn execute(&self, args: &Value, ctx: &ToolContext<'_>) -> ToolOutcome {
        match apply(args, ctx) {
            Ok(outcome) => outcome,
            Err(message) => super::action_error("", &message),
        }
    }
}

fn apply(args: &Value, ctx: &ToolContext<'_>) -> Result<ToolOutcome, String> {
    let Some(scope) = super::catalog_scope(ctx.session_id.as_deref()) else {
        return Err("This tool only runs inside a model catalog update run.".into());
    };
    let models = args
        .get("models")
        .and_then(Value::as_array)
        .ok_or("update_model_catalog needs a `models` array.")?;
    if models.is_empty() {
        return Err("update_model_catalog needs at least one model.".into());
    }
    if models.len() > MAX_ENTRIES {
        return Err(format!(
            "update_model_catalog takes at most {MAX_ENTRIES} models per call."
        ));
    }
    let mut entries = read_catalog(&scope.catalog_path)?;
    let mut added: Vec<String> = Vec::new();
    let mut updated: Vec<String> = Vec::new();
    for item in models {
        let Some(fields) = item.as_object() else {
            return Err("Every model must be an object.".into());
        };
        let raw_id = fields
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if raw_id.is_empty() {
            return Err("Every model needs an id.".into());
        }
        let Some(model_id) = scope_model(&scope, &raw_id) else {
            return Err(format!("`{raw_id}` is not a model of this provider."));
        };
        let merged = merge_model(&scope, &entries, &model_id, fields)?;
        match entries
            .iter()
            .position(|entry| entry_matches(entry, &model_id))
        {
            Some(index) => {
                entries[index] = merged;
                updated.push(model_id);
            }
            None => {
                entries.push(merged);
                added.push(model_id);
            }
        }
    }
    entries.sort_by(|left, right| left.id.cmp(&right.id));
    write_catalog(&scope.catalog_path, &entries)?;

    let mut summary = String::new();
    summary.push_str(&format!("status: ok\nprovider: {}\n", scope.provider_id));
    summary.push_str(&format!("added: {}\n", added.join(", ")));
    summary.push_str(&format!("updated: {}\n", updated.join(", ")));
    summary.push_str("note: The app reads this catalog now. The models use the new data.");
    Ok(ToolOutcome {
        text: super::toon_doc(&[("result", ToonValue::Block(&summary))]),
        display: ToolDisplay {
            kind: TOOL_KIND_ACTION.to_string(),
            path: Some("catalog.json".to_string()),
            status: Some("ok".into()),
            ..ToolDisplay::default()
        },
        snapshot: None,
        image_png: None,
        file: None,
    })
}

/// The model id of the provider that matches the given id.
fn scope_model(scope: &CatalogScope, raw_id: &str) -> Option<String> {
    if let Some(model) = scope.models.iter().find(|model| same_id(model, raw_id)) {
        return Some(model.clone());
    }
    // The catalog knows the model under another id. The run may use that id too.
    for entry in &scope.entries {
        let known =
            same_id(&entry.id, raw_id) || entry.aliases.iter().any(|alias| same_id(alias, raw_id));
        if !known {
            continue;
        }
        if let Some(model) = scope
            .models
            .iter()
            .find(|model| entry_matches(entry, model))
        {
            return Some(model.clone());
        }
    }
    None
}

fn same_id(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

/// An entry belongs to a model when its id or one of its aliases is that model.
fn entry_matches(entry: &CatalogEntry, model_id: &str) -> bool {
    same_id(&entry.id, model_id) || entry.aliases.iter().any(|alias| same_id(alias, model_id))
}

/// Merge the patch onto the entry the catalog holds for the model.
fn merge_model(
    scope: &CatalogScope,
    entries: &[CatalogEntry],
    model_id: &str,
    fields: &Map<String, Value>,
) -> Result<CatalogEntry, String> {
    let base = entries
        .iter()
        .find(|entry| entry_matches(entry, model_id))
        .or_else(|| {
            scope
                .entries
                .iter()
                .find(|entry| entry_matches(entry, model_id))
        });
    let mut merged = match base {
        Some(base) => merge_entry(base, fields)?,
        None => new_entry(model_id, fields)?,
    };
    if let Some(base) = base {
        if !same_id(&base.id, model_id)
            && !merged.aliases.iter().any(|alias| same_id(alias, &base.id))
        {
            merged.aliases.push(base.id.clone());
        }
    }
    merged.id = model_id.to_string();
    Ok(merged)
}

/// Build an entry for a model the catalog does not know yet.
fn new_entry(model_id: &str, fields: &Map<String, Value>) -> Result<CatalogEntry, String> {
    let request = fields.get("request").and_then(Value::as_object);
    let has_request = request
        .map(|spec| spec.contains_key("known") && spec.contains_key("native"))
        .unwrap_or(false);
    if !has_request {
        return Err("A new model needs a `request` object with `known` and `native`.".into());
    }
    let mut map = fields.clone();
    map.insert("id".to_string(), Value::String(model_id.to_string()));
    serde_json::from_value::<CatalogEntry>(Value::Object(map))
        .map_err(|error| format!("The new entry is not a valid catalog entry: {error}"))
}

fn read_catalog(path: &Path) -> Result<Vec<CatalogEntry>, String> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path)
        .map_err(|error| format!("Unable to read the user catalog: {error}"))?;
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&raw).map_err(|error| format!("The user catalog is not valid: {error}"))
}

fn write_catalog(path: &Path, entries: &[CatalogEntry]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Unable to create the catalog folder: {error}"))?;
    }
    let json = serde_json::to_string_pretty(entries).map_err(|error| error.to_string())?;
    write_atomic(path, &json).map_err(|error| format!("Unable to write the user catalog: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> CatalogScope {
        CatalogScope {
            provider_id: "z.ai".to_string(),
            models: vec!["glm-4.6".to_string(), "glm-5.4".to_string()],
            entries: vec![CatalogEntry {
                id: "z-ai/glm-4.6".to_string(),
                display_name: None,
                family: None,
                knowledge: None,
                context_window: Some(204800),
                max_output_tokens: None,
                input: Vec::new(),
                output: Vec::new(),
                reasoning: false,
                tool_call: false,
                structured_output: false,
                attachment: false,
                attachment_types: Vec::new(),
                multimodal: false,
                effort_levels: Vec::new(),
                request: None,
                cost: None,
                aliases: vec!["glm-4.6".to_string()],
            }],
            catalog_path: PathBuf::from("/tmp/does-not-matter.json"),
        }
    }

    fn patch(id: &str) -> Map<String, Value> {
        let mut fields = Map::new();
        fields.insert("id".to_string(), Value::String(id.to_string()));
        fields
    }

    #[test]
    fn an_id_outside_the_provider_is_refused() {
        let scope = scope();
        assert!(scope_model(&scope, "gpt-5").is_none());
        assert_eq!(scope_model(&scope, "GLM-4.6").as_deref(), Some("glm-4.6"));
    }

    #[test]
    fn the_id_the_catalog_knows_is_accepted() {
        let scope = scope();
        assert_eq!(
            scope_model(&scope, "z-ai/glm-4.6").as_deref(),
            Some("glm-4.6")
        );
    }

    #[test]
    fn a_patch_lands_on_the_entry_the_catalog_holds() {
        let scope = scope();
        let mut fields = patch("glm-4.6");
        fields.insert("contextWindow".to_string(), json!(131072));
        let merged = merge_model(&scope, &[], "glm-4.6", &fields).unwrap();
        assert_eq!(merged.id, "glm-4.6");
        assert_eq!(merged.context_window, Some(131072));
        assert!(merged.aliases.iter().any(|alias| alias == "z-ai/glm-4.6"));
    }

    #[test]
    fn a_new_model_needs_a_wire_contract() {
        let scope = scope();
        let error = merge_model(&scope, &[], "glm-5.4", &patch("glm-5.4")).unwrap_err();
        assert!(error.contains("request"));
    }

    #[test]
    fn a_new_model_with_a_wire_contract_is_built() {
        let scope = scope();
        let mut fields = patch("glm-5.4");
        fields.insert(
            "request".to_string(),
            json!({ "known": false, "native": ["openai"] }),
        );
        let merged = merge_model(&scope, &[], "glm-5.4", &fields).unwrap();
        assert_eq!(merged.id, "glm-5.4");
        assert!(merged.request.is_some());
    }
}
