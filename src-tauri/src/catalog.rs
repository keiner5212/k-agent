use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tauri::AppHandle;

use crate::providers::{derive_attachment_types, ModelCost, ModelInfo};

const CACHE_FILE: &str = "models-dev-cache.json";
const USER_CATALOG_FILE: &str = "catalog.json";
const MODELS_DEV_URL: &str = "https://models.dev/api.json";
const CACHE_TTL_SECS: i64 = 86_400;
const FETCH_TIMEOUT: Duration = Duration::from_secs(12);
const BUNDLED: &str = include_str!("../catalog/models.json");

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub reasoning: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub tool_call: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub structured_output: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub attachment: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachment_types: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub multimodal: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort_levels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ModelRequestSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<ModelCost>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelRequestSpec {
    #[serde(default, skip_serializing_if = "is_false")]
    pub known: bool,
    pub native: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ModelReasoningSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling: Option<ModelSamplingSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_field: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub tier_may_reject: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub reasoning_split_openai: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub opus5_disable_limit: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub gemini_top_p: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ModelReasoningSpec {
    Unsupported,
    Unknown,
    Thinking {
        modes: Vec<String>,
        default_mode: String,
        locked_on: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anthropic_default_mode: Option<String>,
    },
    Effort {
        levels: Vec<String>,
        default_level: String,
    },
    GeminiLevel {
        levels: Vec<String>,
        default_level: String,
    },
    GeminiBudget {
        modes: Vec<String>,
        default_mode: String,
        locked_on: bool,
    },
    AnthropicExtended {
        default_on: bool,
        interleaved: bool,
    },
    Claude {
        thinking_modes: Vec<String>,
        default_thinking: String,
        locked_on: bool,
        levels: Vec<String>,
        default_level: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ModelSamplingSpec {
    Fixed {
        value: f64,
    },
    Range {
        min: f64,
        max: f64,
        default_value: f64,
    },
}

#[derive(Debug, Default)]
pub struct Catalog {
    by_id: HashMap<String, CatalogEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogCache {
    fetched_at: i64,
    entries: Vec<CatalogEntry>,
}

#[derive(Debug, Deserialize)]
struct ModelsDevModel {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    knowledge: Option<String>,
    #[serde(default)]
    limit: Option<ModelsDevLimit>,
    #[serde(default)]
    modalities: Option<ModelsDevModalities>,
    #[serde(default)]
    reasoning: bool,
    #[serde(default)]
    tool_call: bool,
    #[serde(default)]
    structured_output: bool,
    #[serde(default)]
    attachment: bool,
    #[serde(default)]
    reasoning_options: Vec<ModelsDevReasoningOption>,
    #[serde(default)]
    cost: Option<ModelsDevCost>,
}

#[derive(Debug, Deserialize)]
struct ModelsDevCost {
    #[serde(default)]
    input: Option<f64>,
    #[serde(default)]
    output: Option<f64>,
    #[serde(default)]
    reasoning: Option<f64>,
    #[serde(default)]
    cache_read: Option<f64>,
    #[serde(default)]
    cache_write: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct ModelsDevLimit {
    #[serde(default)]
    context: Option<u64>,
    #[serde(default)]
    output: Option<u64>,
    #[serde(default)]
    input: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ModelsDevModalities {
    #[serde(default)]
    input: Vec<String>,
    #[serde(default)]
    output: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ModelsDevReasoningOption {
    #[serde(default, rename = "type")]
    option_type: Option<String>,
    #[serde(default)]
    values: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ModelsDevProvider {
    #[serde(default)]
    models: HashMap<String, ModelsDevModel>,
}

impl Catalog {
    fn insert(&mut self, mut entry: CatalogEntry) {
        if entry.attachment_types.is_empty() {
            entry.attachment_types = derive_attachment_types(&entry.input, entry.attachment);
        }
        let mut keys = Vec::with_capacity(1 + entry.aliases.len());
        keys.push(normalize_id(&entry.id));
        for alias in &entry.aliases {
            keys.push(normalize_id(alias));
        }
        if entry.cost.is_none() {
            for key in &keys {
                if let Some(current) = self.by_id.get(key) {
                    if current.cost.is_some() {
                        entry.cost = current.cost.clone();
                        break;
                    }
                }
            }
        }
        for key in keys {
            self.by_id.insert(key, entry.clone());
        }
    }

    fn extend(&mut self, entries: impl IntoIterator<Item = CatalogEntry>) {
        for entry in entries {
            self.insert(entry);
        }
    }

    pub fn lookup(&self, model_id: &str) -> Option<&CatalogEntry> {
        let normalized = normalize_id(model_id);
        if let Some(entry) = self.by_id.get(&normalized) {
            return Some(entry);
        }
        normalized
            .strip_suffix("-highspeed")
            .and_then(|base| self.by_id.get(base))
    }

    pub fn apply(&self, model: &mut ModelInfo) {
        let Some(entry) = self.lookup(&model.id) else {
            if model.family.is_none() {
                model.family = Some(id_family(&model.id));
            }
            if model.attachment_types.is_empty() {
                model.attachment_types = derive_attachment_types(&model.input, model.attachment);
            }
            model.sync_multimodal();
            return;
        };
        if model.context_window.is_none() {
            model.context_window = entry.context_window;
        }
        if model.max_output_tokens.is_none() {
            model.max_output_tokens = entry.max_output_tokens;
        }
        if model.display_name.is_none() {
            model.display_name = entry.display_name.clone();
        }
        if model.family.is_none() {
            model.family = entry.family.clone().or_else(|| Some(id_family(&model.id)));
        }
        if model.knowledge.is_none() {
            model.knowledge = entry.knowledge.clone();
        }
        if model.input.is_empty() {
            model.input = entry.input.clone();
        }
        if model.output.is_empty() {
            model.output = entry.output.clone();
        }
        if model.effort_levels.is_empty() {
            model.effort_levels = entry.effort_levels.clone();
        }
        if model.cost.is_none() {
            model.cost = entry.cost.clone();
        }
        model.reasoning |= entry.reasoning;
        model.tool_call |= entry.tool_call;
        model.structured_output |= entry.structured_output;
        model.attachment |= entry.attachment;
        model.multimodal |= entry.multimodal;
        if !entry.attachment_types.is_empty() {
            model.attachment_types = entry.attachment_types.clone();
        }
        if model.attachment_types.is_empty() {
            model.attachment_types = derive_attachment_types(&model.input, model.attachment);
        }
        model.sync_multimodal();
    }
}

pub async fn load(app: &AppHandle) -> Catalog {
    let mut catalog = Catalog::default();
    catalog.extend(bundled_entries().iter().cloned());
    if let Ok(entries) = load_remote_or_cache(app).await {
        catalog.overlay_fresh_metadata(&entries);
    }
    catalog.extend(read_user_catalog(app).await);
    catalog
}

/// The catalog file the user owns. The catalog update writes it.
pub fn user_catalog_path(app: &AppHandle) -> Result<PathBuf, String> {
    crate::paths::config_file(app, USER_CATALOG_FILE)
}

/// The entries the user added or changed. They win over the bundled catalog.
pub async fn read_user_catalog(app: &AppHandle) -> Vec<CatalogEntry> {
    let Ok(path) = user_catalog_path(app) else {
        return Vec::new();
    };
    let Ok(raw) = tokio::fs::read_to_string(&path).await else {
        return Vec::new();
    };
    let entries: Vec<CatalogEntry> = serde_json::from_str(&raw).unwrap_or_default();
    if let Ok(mut catalog) = user_catalog().lock() {
        let mut next = Catalog::default();
        next.extend(entries.iter().cloned());
        *catalog = next;
    }
    entries
}

/// Merge the fields of a patch into an entry. The patch wins, an alias is never dropped.
pub fn merge_entry(
    base: &CatalogEntry,
    patch: &Map<String, Value>,
) -> Result<CatalogEntry, String> {
    let mut map = serde_json::to_value(base)
        .map_err(|error| error.to_string())?
        .as_object()
        .cloned()
        .unwrap_or_default();
    for (key, value) in patch {
        if key == "id" {
            continue;
        }
        if key == "aliases" {
            map.insert(
                "aliases".to_string(),
                Value::Array(merged_aliases(&base.aliases, value)),
            );
            continue;
        }
        if key == "request" {
            map.insert(
                "request".to_string(),
                merged_request(map.get("request"), value),
            );
            continue;
        }
        map.insert(key.clone(), value.clone());
    }
    serde_json::from_value(Value::Object(map)).map_err(|error| error.to_string())
}

/// A request patch keeps the contract fields of the base it does not mention.
fn merged_request(base: Option<&Value>, incoming: &Value) -> Value {
    let (Some(base), Some(incoming)) = (base.and_then(Value::as_object), incoming.as_object())
    else {
        return incoming.clone();
    };
    let mut merged = base.clone();
    for (key, value) in incoming {
        merged.insert(key.clone(), value.clone());
    }
    Value::Object(merged)
}

fn merged_aliases(base: &[String], incoming: &Value) -> Vec<Value> {
    let mut aliases = base.to_vec();
    if let Some(items) = incoming.as_array() {
        for item in items {
            let Some(alias) = item.as_str() else { continue };
            if !aliases.iter().any(|current| current == alias) {
                aliases.push(alias.to_string());
            }
        }
    }
    aliases.into_iter().map(Value::String).collect()
}

impl Catalog {
    fn overlay_fresh_metadata(&mut self, remote: &[CatalogEntry]) {
        for incoming in remote {
            let Some(canonical) = self.lookup(&incoming.id).map(|entry| entry.id.clone()) else {
                continue;
            };
            for existing in self.by_id.values_mut() {
                if existing.id != canonical {
                    continue;
                }
                copy_fresh(existing, incoming);
            }
        }
    }
}

fn copy_fresh(existing: &mut CatalogEntry, incoming: &CatalogEntry) {
    if incoming.context_window.is_some() {
        existing.context_window = incoming.context_window;
    }
    if incoming.max_output_tokens.is_some() {
        existing.max_output_tokens = incoming.max_output_tokens;
    }
    if incoming.knowledge.is_some() {
        existing.knowledge.clone_from(&incoming.knowledge);
    }
    if incoming.cost.is_some() {
        existing.cost.clone_from(&incoming.cost);
    }
    if !incoming.input.is_empty() {
        existing.input.clone_from(&incoming.input);
    }
    if !incoming.output.is_empty() {
        existing.output.clone_from(&incoming.output);
    }
    existing.reasoning |= incoming.reasoning;
    existing.tool_call |= incoming.tool_call;
    existing.structured_output |= incoming.structured_output;
    existing.attachment |= incoming.attachment;
    existing.multimodal |= incoming.multimodal;
    if !incoming.attachment_types.is_empty() {
        existing
            .attachment_types
            .clone_from(&incoming.attachment_types);
    }
}

fn bundled_entries() -> &'static [CatalogEntry] {
    static ENTRIES: OnceLock<Vec<CatalogEntry>> = OnceLock::new();
    ENTRIES
        .get_or_init(|| serde_json::from_str(BUNDLED).unwrap_or_default())
        .as_slice()
}

pub fn bundled_lookup(model_id: &str) -> Option<&'static CatalogEntry> {
    static INDEX: OnceLock<Catalog> = OnceLock::new();
    INDEX
        .get_or_init(|| {
            let mut catalog = Catalog::default();
            catalog.extend(bundled_entries().iter().cloned());
            catalog
        })
        .lookup(model_id)
}

fn user_catalog() -> &'static Mutex<Catalog> {
    static CACHE: OnceLock<Mutex<Catalog>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Catalog::default()))
}

/// The wire contract of a model. The user catalog wins over the bundled one.
pub fn request_spec(model_id: &str) -> Option<ModelRequestSpec> {
    let from_user = user_catalog().lock().ok().and_then(|catalog| {
        catalog
            .lookup(model_id)
            .and_then(|entry| entry.request.clone())
    });
    from_user.or_else(|| bundled_lookup(model_id).and_then(|entry| entry.request.clone()))
}

fn cache_path(app: &AppHandle) -> Option<PathBuf> {
    crate::paths::config_file(app, CACHE_FILE).ok()
}

async fn load_remote_or_cache(app: &AppHandle) -> Result<Vec<CatalogEntry>, String> {
    let path = cache_path(app).ok_or_else(|| "catalog cache path unavailable".to_string())?;
    let cached = read_cache(&path).await.ok();
    let now = chrono::Utc::now().timestamp();
    let fresh = cached
        .as_ref()
        .map(|cache| now.saturating_sub(cache.fetched_at) < CACHE_TTL_SECS)
        .unwrap_or(false);
    if fresh {
        return Ok(cached.unwrap().entries);
    }
    match fetch_models_dev().await {
        Ok(entries) => {
            let cache = CatalogCache {
                fetched_at: now,
                entries: entries.clone(),
            };
            if let Ok(json) = serde_json::to_string(&cache) {
                if let Some(parent) = path.parent() {
                    let _ = tokio::fs::create_dir_all(parent).await;
                }
                let _ = tokio::fs::write(path, json).await;
            }
            Ok(entries)
        }
        Err(error) => cached.map(|cache| cache.entries).ok_or(error),
    }
}

async fn read_cache(path: &PathBuf) -> Result<CatalogCache, String> {
    let data = tokio::fs::read_to_string(path)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&data).map_err(|e| e.to_string())
}

async fn fetch_models_dev() -> Result<Vec<CatalogEntry>, String> {
    let client = reqwest::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .user_agent(concat!("k-agent/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(MODELS_DEV_URL)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("models.dev status {}", resp.status()));
    }
    let providers: HashMap<String, ModelsDevProvider> =
        resp.json().await.map_err(|e| e.to_string())?;
    let mut by_id: HashMap<String, CatalogEntry> = HashMap::new();
    for provider in providers.into_values() {
        for (key, model) in provider.models {
            let entry = catalog_from_models_dev(key, model);
            let key = normalize_id(&entry.id);
            by_id
                .entry(key)
                .and_modify(|current| {
                    if richer_than(current, &entry) {
                        let mut next = entry.clone();
                        if next.cost.is_none() {
                            next.cost = current.cost.clone();
                        }
                        *current = next;
                    } else if current.cost.is_none() {
                        current.cost = entry.cost.clone();
                    }
                })
                .or_insert(entry);
        }
    }
    Ok(by_id.into_values().collect())
}

fn catalog_from_models_dev(key: String, model: ModelsDevModel) -> CatalogEntry {
    let input = unique_nonempty(
        model
            .modalities
            .as_ref()
            .map(|m| m.input.clone())
            .unwrap_or_default(),
    );
    let output = unique_nonempty(
        model
            .modalities
            .as_ref()
            .map(|m| m.output.clone())
            .unwrap_or_default(),
    );
    let effort_levels = effort_from_options(&model.reasoning_options);
    CatalogEntry {
        id: model.id.unwrap_or(key),
        display_name: model.name,
        family: empty_to_none(model.family),
        knowledge: empty_to_none(model.knowledge),
        context_window: model
            .limit
            .as_ref()
            .and_then(|limit| limit.context.or(limit.input)),
        max_output_tokens: model.limit.as_ref().and_then(|limit| limit.output),
        multimodal: is_media_input(&input),
        reasoning: model.reasoning,
        tool_call: model.tool_call,
        structured_output: model.structured_output,
        attachment: model.attachment,
        attachment_types: derive_attachment_types(&input, model.attachment),
        effort_levels,
        request: None,
        input,
        output,
        cost: model.cost.and_then(model_cost_from_dev),
        aliases: Vec::new(),
    }
}

fn model_cost_from_dev(cost: ModelsDevCost) -> Option<ModelCost> {
    let input = cost.input?;
    let output = cost.output?;
    Some(ModelCost {
        input,
        output,
        reasoning: cost.reasoning,
        cache_read: cost.cache_read,
        cache_write: cost.cache_write,
    })
}

fn effort_from_options(options: &[ModelsDevReasoningOption]) -> Vec<String> {
    let mut levels = Vec::new();
    for option in options {
        let values = unique_nonempty(
            option
                .values
                .iter()
                .filter_map(|value| {
                    value
                        .as_str()
                        .map(str::trim)
                        .filter(|item| !item.is_empty())
                })
                .map(str::to_string),
        );
        if !values.is_empty() {
            levels.extend(values);
        } else if option.option_type.as_deref() == Some("toggle") {
            levels.extend(["off".into(), "on".into()]);
        }
    }
    unique_nonempty(levels)
}

fn unique_nonempty(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashMap::new();
    let mut out = Vec::new();
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.contains_key(&key) {
            continue;
        }
        seen.insert(key, ());
        out.push(trimmed.to_string());
    }
    out
}

fn richer_than(current: &CatalogEntry, candidate: &CatalogEntry) -> bool {
    score(candidate) > score(current)
}

fn score(entry: &CatalogEntry) -> (usize, usize, u8, u8, u8, u8) {
    (
        entry.effort_levels.len(),
        entry.input.len(),
        u8::from(entry.context_window.is_some()),
        u8::from(entry.cost.is_some()),
        u8::from(entry.reasoning),
        u8::from(entry.tool_call),
    )
}

fn is_media_input(input: &[String]) -> bool {
    input.iter().any(|item| {
        matches!(
            item.to_ascii_lowercase().as_str(),
            "image" | "audio" | "video" | "pdf"
        )
    })
}

fn empty_to_none(value: Option<String>) -> Option<String> {
    value.and_then(|item| {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn normalize_id(id: &str) -> String {
    id.trim().to_ascii_lowercase()
}

fn id_family(id: &str) -> String {
    let lower = id.to_ascii_lowercase();
    if let Some(stripped) = lower.strip_suffix("-highspeed") {
        return id[..stripped.len()].to_string();
    }
    id.to_string()
}
