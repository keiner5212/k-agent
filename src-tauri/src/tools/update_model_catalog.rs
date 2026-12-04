use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::tool_utils::files::write_atomic;
use super::{Tool, ToolContext, ToolDisplay, ToolOutcome, ToolSpec, ToonValue, TOOL_KIND_ACTION};
use crate::catalog::CatalogEntry;

pub const NAME: &str = "update_model_catalog";

const DESCRIPTION: &str = "Update the bundled model catalog for one provider. Merges the given entries into src-tauri/catalog/models.json and refreshes the date in docs/model-catalog.md. Entries are matched by id. Nothing is deleted.";

const MAX_ENTRIES: usize = 200;
const MAX_CATALOG_BYTES: u64 = 8 * 1024 * 1024;

const CATALOG_RELATIVE: &str = "src-tauri/catalog/models.json";
const DOCS_RELATIVE: &str = "docs/model-catalog.md";

const ENTRY_KEYS: [&str; 18] = [
    "id",
    "displayName",
    "family",
    "knowledge",
    "contextWindow",
    "maxOutputTokens",
    "input",
    "output",
    "reasoning",
    "toolCall",
    "structuredOutput",
    "attachment",
    "attachmentTypes",
    "multimodal",
    "effortLevels",
    "request",
    "cost",
    "aliases",
];

/// The provider and the checkout one catalog run may touch.
#[derive(Clone, Debug)]
pub struct CatalogScope {
    pub provider_id: String,
    pub prefix: String,
    pub root: PathBuf,
}

pub struct UpdateModelCatalogTool;

impl Tool for UpdateModelCatalogTool {
    fn spec(&self) -> ToolSpec {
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
                                "id": { "type": "string", "description": "Catalog id, `<provider>/<model>`." },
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
                                        "native": { "type": "array", "items": { "type": "string" } }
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
    let root = canonical_root(&scope.root)?;
    let catalog_path = root.join(CATALOG_RELATIVE);
    let docs_path = root.join(DOCS_RELATIVE);
    guard_target(&root, &catalog_path)?;
    guard_target(&root, &docs_path)?;

    let original = fs::read_to_string(&catalog_path)
        .map_err(|error| format!("Unable to read `{CATALOG_RELATIVE}`: {error}"))?;
    if original.len() as u64 > MAX_CATALOG_BYTES {
        return Err(format!(
            "`{CATALOG_RELATIVE}` is larger than {MAX_CATALOG_BYTES} bytes."
        ));
    }
    let (merged, added, updated) = apply_patch(&original, models, &scope.prefix)?;

    if let Err(error) = serde_json::from_str::<Vec<CatalogEntry>>(&merged) {
        return Err(format!("The merged catalog is not valid: {error}"));
    }
    write_atomic(&catalog_path, &merged)
        .map_err(|error| format!("Unable to write `{CATALOG_RELATIVE}`: {error}"))?;

    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let refreshed = refresh_docs(&docs_path, &today)?;

    let mut summary = String::new();
    summary.push_str(&format!("status: ok\nprovider: {}\n", scope.provider_id));
    summary.push_str(&format!("added: {}\n", added.join(", ")));
    summary.push_str(&format!("updated: {}\n", updated.join(", ")));
    summary.push_str(&format!("refreshedOn: {today}\n"));
    summary.push_str(&format!("docsRefreshed: {refreshed}\n"));
    summary
        .push_str("note: The running app still uses the bundled catalog. Rebuild to pick it up.");

    Ok(ToolOutcome {
        text: super::toon_doc(&[("result", ToonValue::Block(&summary))]),
        display: ToolDisplay {
            kind: TOOL_KIND_ACTION.to_string(),
            path: Some(CATALOG_RELATIVE.to_string()),
            status: Some("ok".into()),
            ..ToolDisplay::default()
        },
        snapshot: None,
        image_png: None,
        file: None,
    })
}

fn canonical_root(root: &Path) -> Result<PathBuf, String> {
    let root = dunce::canonicalize(root).map_err(|error| {
        format!(
            "Unable to open the source checkout `{}`: {error}",
            root.display()
        )
    })?;
    let manifest = fs::read_to_string(root.join("src-tauri/Cargo.toml"))
        .map_err(|error| format!("`src-tauri/Cargo.toml` is missing: {error}"))?;
    if !manifest.contains("name = \"k-agent\"") {
        return Err("The source checkout is not a k-agent checkout.".into());
    }
    if !root.join("src-tauri/src/catalog.rs").is_file() {
        return Err("`src-tauri/src/catalog.rs` is missing.".into());
    }
    Ok(root)
}

fn guard_target(root: &Path, path: &Path) -> Result<(), String> {
    for dir in [
        root.join("src-tauri/catalog"),
        root.join("src-tauri"),
        root.join("docs"),
    ] {
        if let Ok(meta) = fs::symlink_metadata(&dir) {
            if meta.file_type().is_symlink() {
                return Err(format!("`{}` is a symlink.", dir.display()));
            }
        }
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(format!("`{}` is a symlink.", path.display()));
        }
    }
    if !path.exists() {
        return Ok(());
    }
    let canonical = dunce::canonicalize(path)
        .map_err(|error| format!("Unable to resolve `{}`: {error}", path.display()))?;
    if !canonical.starts_with(root) {
        return Err(format!(
            "`{}` is outside the source checkout.",
            path.display()
        ));
    }
    Ok(())
}

/// Merge the patch into the catalog text. Only the entries that changed are rewritten.
fn apply_patch(
    original: &str,
    patch: &[Value],
    prefix: &str,
) -> Result<(String, Vec<String>, Vec<String>), String> {
    let elements = array_elements(original);
    if elements.is_empty() {
        return Err(format!("`{CATALOG_RELATIVE}` has no entries."));
    }
    let mut parts: Vec<String> = Vec::with_capacity(elements.len());
    let mut ids: Vec<String> = Vec::with_capacity(elements.len());
    let mut values: Vec<Value> = Vec::with_capacity(elements.len());
    for span in &elements {
        let text = &original[span.clone()];
        let value: Value = serde_json::from_str(text)
            .map_err(|error| format!("`{CATALOG_RELATIVE}` has a broken entry: {error}"))?;
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        ids.push(id);
        values.push(value);
        parts.push(text.to_string());
    }
    let indent = elements
        .first()
        .map(|span| line_indent(original, span))
        .unwrap_or(2);
    if join_parts(&parts, indent) != original {
        return Err(format!(
            "`{CATALOG_RELATIVE}` does not match the catalog format. Nothing was written."
        ));
    }
    let mut added: Vec<String> = Vec::new();
    let mut updated: Vec<String> = Vec::new();
    for item in patch {
        let Some(fields) = item.as_object() else {
            return Err("Every model must be an object.".into());
        };
        let id = fields
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() {
            return Err("Every model needs an id.".into());
        }
        if !id.starts_with(&format!("{prefix}/")) {
            return Err(format!("`{id}` is outside the `{prefix}` provider scope."));
        }
        match ids.iter().position(|current| current == &id) {
            Some(index) => {
                parts[index] = merge_fields(&parts[index], &values[index], fields)?;
                updated.push(id);
            }
            None => {
                let entry = new_entry(fields)?;
                let insert_at = ids
                    .iter()
                    .position(|current| current > &id)
                    .unwrap_or(ids.len());
                ids.insert(insert_at, id.clone());
                values.insert(insert_at, Value::Null);
                parts.insert(insert_at, entry);
                added.push(id);
            }
        }
    }
    Ok((join_parts(&parts, indent), added, updated))
}

/// Replace the fields of one entry. The text of every other field stays as it was.
fn merge_fields(
    entry: &str,
    current: &Value,
    fields: &Map<String, Value>,
) -> Result<String, String> {
    let spans = object_fields(entry);
    let indent = spans
        .first()
        .map(|(_, span)| line_indent(entry, span))
        .unwrap_or(4);
    let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
    let mut insertions: Vec<(String, String)> = Vec::new();
    for (key, value) in fields {
        if key == "id" {
            continue;
        }
        let value = if key == "aliases" {
            merge_aliases(current.get("aliases"), value)
        } else {
            value.clone()
        };
        match spans.iter().find(|(name, _)| name == key) {
            Some((_, span)) => replacements.push((span.clone(), render_value(&value, indent))),
            None => insertions.push((key.clone(), render_value(&value, indent))),
        }
    }
    let mut out = entry.to_string();
    replacements.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    for (span, text) in replacements {
        out.replace_range(span, &text);
    }
    if !insertions.is_empty() {
        let mut addition = String::new();
        for (key, text) in insertions {
            addition.push_str(&" ".repeat(indent));
            addition.push_str(&render_key(&key));
            addition.push_str(": ");
            addition.push_str(&text);
            addition.push_str(",\n");
        }
        let insert_at = entry.find('\n').map(|index| index + 1).unwrap_or(1);
        out.insert_str(insert_at, &addition);
    }
    Ok(out)
}

fn merge_aliases(existing: Option<&Value>, incoming: &Value) -> Value {
    let mut aliases: Vec<Value> = Vec::new();
    for source in [existing, Some(incoming)] {
        let Some(Value::Array(items)) = source else {
            continue;
        };
        for item in items {
            if !aliases.contains(item) {
                aliases.push(item.clone());
            }
        }
    }
    Value::Array(aliases)
}

fn new_entry(fields: &Map<String, Value>) -> Result<String, String> {
    let request = fields.get("request").and_then(Value::as_object);
    let has_request = request
        .map(|spec| spec.contains_key("known") && spec.contains_key("native"))
        .unwrap_or(false);
    if !has_request {
        return Err("A new model needs a `request` object with `known` and `native`.".into());
    }
    let mut entry = Map::new();
    for key in ENTRY_KEYS {
        if let Some(value) = fields.get(key) {
            entry.insert(key.to_string(), value.clone());
        }
    }
    for (key, value) in fields {
        if !entry.contains_key(key) {
            entry.insert(key.clone(), value.clone());
        }
    }
    let value = Value::Object(entry);
    serde_json::from_value::<CatalogEntry>(value.clone())
        .map_err(|error| format!("The new entry is not a valid catalog entry: {error}"))?;
    Ok(render_value(&value, 2))
}

fn refresh_docs(path: &Path, today: &str) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let text = fs::read_to_string(path)
        .map_err(|error| format!("Unable to read `{}`: {error}", path.display()))?;
    let trailing_newline = text.ends_with('\n');
    let mut changed = false;
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with("Refreshed on ") {
            out.push(format!("Refreshed on {today}"));
            changed = true;
            continue;
        }
        out.push(line.to_string());
    }
    if !changed {
        return Err("`docs/model-catalog.md` has no `Refreshed on` line.".into());
    }
    let mut updated = out.join("\n");
    if trailing_newline {
        updated.push('\n');
    }
    write_atomic(path, &updated)
        .map_err(|error| format!("Unable to write `{}`: {error}", path.display()))?;
    Ok(true)
}

fn join_parts(parts: &[String], indent: usize) -> String {
    let pad = " ".repeat(indent);
    let mut out = String::from("[\n");
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            out.push_str(",\n");
        }
        out.push_str(&pad);
        out.push_str(part);
    }
    out.push_str("\n]\n");
    out
}

fn line_indent(text: &str, span: &Range<usize>) -> usize {
    let line_start = text[..span.start]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    text[line_start..span.start]
        .chars()
        .take_while(|character| *character == ' ')
        .count()
}

fn render_value(value: &Value, indent: usize) -> String {
    match value {
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| render_value(item, indent))
                .collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => {
            if map.is_empty() {
                return "{}".to_string();
            }
            let pad = " ".repeat(indent + 2);
            let mut out = String::from("{\n");
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad);
                out.push_str(&render_key(key));
                out.push_str(": ");
                out.push_str(&render_value(item, indent + 2));
            }
            out.push('\n');
            out.push_str(&" ".repeat(indent));
            out.push('}');
            out
        }
        other => other.to_string(),
    }
}

fn render_key(key: &str) -> String {
    serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""))
}

fn skip_whitespace(bytes: &[u8], index: &mut usize) {
    while *index < bytes.len() && matches!(bytes[*index], b' ' | b'\n' | b'\t' | b'\r') {
        *index += 1;
    }
}

fn skip_value(bytes: &[u8], index: &mut usize) {
    match bytes.get(*index) {
        Some(b'"') => {
            *index += 1;
            while *index < bytes.len() {
                match bytes[*index] {
                    b'\\' => *index += 1,
                    b'"' => {
                        *index += 1;
                        return;
                    }
                    _ => {}
                }
                *index += 1;
            }
        }
        Some(b'{') | Some(b'[') => {
            let mut depth = 0usize;
            while *index < bytes.len() {
                match bytes[*index] {
                    b'"' => {
                        skip_value(bytes, index);
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            *index += 1;
                            return;
                        }
                    }
                    _ => {}
                }
                *index += 1;
            }
        }
        _ => {
            while *index < bytes.len()
                && !matches!(
                    bytes[*index],
                    b',' | b'}' | b']' | b' ' | b'\n' | b'\t' | b'\r'
                )
            {
                *index += 1;
            }
        }
    }
}

/// The spans of the elements of the top level array.
fn array_elements(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out: Vec<Range<usize>> = Vec::new();
    let Some(open) = text.find('[') else {
        return out;
    };
    let mut index = open + 1;
    loop {
        skip_whitespace(bytes, &mut index);
        if index >= bytes.len() || bytes[index] == b']' {
            break;
        }
        if bytes[index] == b',' {
            index += 1;
            continue;
        }
        let start = index;
        skip_value(bytes, &mut index);
        if index == start {
            break;
        }
        out.push(start..index);
        skip_whitespace(bytes, &mut index);
        if index < bytes.len() && bytes[index] == b',' {
            index += 1;
        }
    }
    out
}

/// The fields of one JSON object with the span of every value.
fn object_fields(text: &str) -> Vec<(String, Range<usize>)> {
    let bytes = text.as_bytes();
    let mut out: Vec<(String, Range<usize>)> = Vec::new();
    let Some(open) = text.find('{') else {
        return out;
    };
    let mut index = open + 1;
    loop {
        skip_whitespace(bytes, &mut index);
        if index >= bytes.len() || bytes[index] == b'}' {
            break;
        }
        if bytes[index] == b',' {
            index += 1;
            continue;
        }
        let key_start = index;
        if bytes[index] == b'"' {
            skip_value(bytes, &mut index);
        } else {
            while index < bytes.len() && bytes[index] != b':' {
                index += 1;
            }
        }
        let key = text[key_start..index].trim_matches('"').to_string();
        skip_whitespace(bytes, &mut index);
        if index < bytes.len() && bytes[index] == b':' {
            index += 1;
        }
        skip_whitespace(bytes, &mut index);
        let value_start = index;
        skip_value(bytes, &mut index);
        out.push((key, value_start..index));
        skip_whitespace(bytes, &mut index);
        if index < bytes.len() && bytes[index] == b',' {
            index += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element_texts(text: &str) -> Vec<String> {
        array_elements(text)
            .into_iter()
            .map(|span| text[span].to_string())
            .collect()
    }

    #[test]
    fn bundled_catalog_keeps_its_format() {
        let text = include_str!("../../catalog/models.json");
        let parts = element_texts(text);
        assert_eq!(parts.len(), 2503);
        assert_eq!(join_parts(&parts, 2), text);
    }

    #[test]
    fn one_changed_field_leaves_every_other_entry_alone() {
        let text = include_str!("../../catalog/models.json");
        let patch = vec![json!({
            "id": "anthropic/claude-3-haiku",
            "contextWindow": 200001
        })];
        let (out, added, updated) = apply_patch(text, &patch, "anthropic").unwrap();
        assert!(added.is_empty());
        assert_eq!(updated, vec!["anthropic/claude-3-haiku".to_string()]);
        let before = element_texts(text);
        let after = element_texts(&out);
        assert_eq!(before.len(), after.len());
        let changed = before
            .iter()
            .zip(after.iter())
            .filter(|(left, right)| left != right)
            .count();
        assert_eq!(changed, 1);
        assert!(after
            .iter()
            .any(|entry| entry.contains("\"contextWindow\": 200001")));
    }

    #[test]
    fn a_new_entry_lands_in_id_order() {
        let text = "[\n  {\n    \"id\": \"openai/gpt-5\"\n  }\n]\n";
        let patch = vec![json!({
            "id": "openai/gpt-4",
            "request": { "known": true, "native": ["openai"] }
        })];
        let (out, added, updated) = apply_patch(text, &patch, "openai").unwrap();
        assert_eq!(added, vec!["openai/gpt-4".to_string()]);
        assert!(updated.is_empty());
        let ids: Vec<String> = element_texts(&out)
            .iter()
            .map(|entry| {
                serde_json::from_str::<Value>(entry).unwrap()["id"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(ids, vec!["openai/gpt-4", "openai/gpt-5"]);
    }

    #[test]
    fn a_model_outside_the_scope_is_refused() {
        let text = "[\n  {\n    \"id\": \"openai/gpt-5\"\n  }\n]\n";
        let patch = vec![json!({ "id": "anthropic/claude-3-haiku" })];
        let error = apply_patch(text, &patch, "openai").unwrap_err();
        assert!(error.contains("outside"));
    }
}
