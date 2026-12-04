use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use rand::Rng;
use regex_syntax::hir::{Hir, HirKind};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelCost {
    pub input: f64,
    pub output: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

const PROVIDERS_FILE: &str = "providers.json";
const PROVIDER_KEYS_FILE: &str = "provider-keys.json";
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_HEADERS: usize = 32;
const MAX_HEADER_NAME: usize = 128;
const MAX_HEADER_VALUE: usize = 8192;
const GENERATED_HEADERS_FILE: &str = "generated-headers.json";
const HEADER_PATTERN_REPEAT: u32 = 64;
const HEADER_SAMPLE_TRIES: usize = 16;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ProviderKind {
    #[serde(rename = "openai-like")]
    OpenAi,
    #[serde(rename = "anthropic-like")]
    Anthropic,
    #[serde(rename = "gemini-like")]
    Gemini,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum ModelSource {
    #[default]
    Detected,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge: Option<String>,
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
    pub cost: Option<ModelCost>,
    #[serde(default, skip_serializing_if = "is_detected")]
    pub source: ModelSource,
    #[serde(default, skip_serializing_if = "is_false")]
    pub user_edited: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub favorite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<UserRequestSpec>,
}

impl ModelInfo {
    pub fn detected(id: &str) -> Self {
        Self {
            id: id.to_string(),
            context_window: None,
            max_output_tokens: None,
            display_name: None,
            family: None,
            knowledge: None,
            input: Vec::new(),
            output: Vec::new(),
            reasoning: false,
            tool_call: false,
            structured_output: false,
            attachment: false,
            attachment_types: Vec::new(),
            multimodal: false,
            effort_levels: Vec::new(),
            cost: None,
            source: ModelSource::Detected,
            user_edited: false,
            favorite: false,
            request: None,
        }
    }

    pub fn sync_multimodal(&mut self) {
        self.multimodal |= self.input.iter().any(|item| {
            matches!(
                item.to_ascii_lowercase().as_str(),
                "image" | "audio" | "video" | "pdf"
            )
        });
    }
}

pub(crate) fn derive_attachment_types(input: &[String], attachment: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |value: &str| {
        let key = value.to_ascii_lowercase();
        if seen.insert(key.clone()) {
            out.push(key);
        }
    };
    for item in input {
        match item.to_ascii_lowercase().as_str() {
            "image" | "pdf" | "video" | "audio" => push(item),
            _ => {}
        }
    }
    if attachment {
        push("text");
        push("document");
    }
    out
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum UserParamKind {
    String,
    Number,
    Bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UserRequestParam {
    pub name: String,
    pub kind: UserParamKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", from = "UserRequestWire")]
pub struct UserRequestSpec {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<UserRequestParam>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct UserRequestWire {
    #[serde(default)]
    params: Vec<UserRequestParam>,
    #[serde(default)]
    thinking_modes: Vec<String>,
    #[serde(default)]
    effort_levels: Vec<String>,
    #[serde(default)]
    temperature: Option<f64>,
    #[serde(default)]
    service_tiers: Vec<String>,
}

impl From<UserRequestWire> for UserRequestSpec {
    fn from(wire: UserRequestWire) -> Self {
        if !wire.params.is_empty() {
            return Self {
                params: wire.params,
            };
        }
        let mut params = Vec::new();
        if !wire.thinking_modes.is_empty() {
            params.push(UserRequestParam {
                name: "thinking".into(),
                kind: UserParamKind::String,
                values: wire.thinking_modes,
            });
        }
        if !wire.effort_levels.is_empty() {
            params.push(UserRequestParam {
                name: "effort".into(),
                kind: UserParamKind::String,
                values: wire.effort_levels,
            });
        }
        if let Some(temperature) = wire.temperature {
            params.push(UserRequestParam {
                name: "temperature".into(),
                kind: UserParamKind::Number,
                values: vec![temperature.to_string()],
            });
        }
        if !wire.service_tiers.is_empty() {
            params.push(UserRequestParam {
                name: "serviceTier".into(),
                kind: UserParamKind::String,
                values: wire.service_tiers,
            });
        }
        Self { params }
    }
}

impl UserRequestSpec {
    pub fn active(&self) -> bool {
        self.params
            .iter()
            .any(|param| !param.name.trim().is_empty())
    }
}

fn normalize_request(spec: UserRequestSpec) -> Option<UserRequestSpec> {
    let params = spec
        .params
        .into_iter()
        .filter_map(|mut param| {
            let name = param.name.trim().to_string();
            if name.is_empty() {
                return None;
            }
            param.name = name;
            if param.kind == UserParamKind::Bool {
                param.values.clear();
            } else {
                param.values = clean_list(param.values);
            }
            Some(param)
        })
        .collect::<Vec<_>>();
    if params.is_empty() {
        None
    } else {
        Some(UserRequestSpec { params })
    }
}

fn sanitize_cost(cost: Option<ModelCost>) -> Option<ModelCost> {
    let cost = cost?;
    if !cost.input.is_finite() || !cost.output.is_finite() || cost.input < 0.0 || cost.output < 0.0
    {
        return None;
    }
    let finite = |value: Option<f64>| value.filter(|item| item.is_finite() && *item >= 0.0);
    Some(ModelCost {
        input: cost.input,
        output: cost.output,
        reasoning: finite(cost.reasoning),
        cache_read: finite(cost.cache_read),
        cache_write: finite(cost.cache_write),
    })
}

fn clean_list(values: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() || out.iter().any(|item: &String| item == trimmed) {
            continue;
        }
        out.push(trimmed.to_string());
    }
    out
}

fn keep_local(model: &ModelInfo) -> bool {
    model.user_edited || model.source == ModelSource::Custom
}

fn is_detected(value: &ModelSource) -> bool {
    matches!(value, ModelSource::Detected)
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn deserialize_models<'de, D>(deserializer: D) -> Result<Vec<ModelInfo>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let values = Vec::<serde_json::Value>::deserialize(deserializer)?;
    values
        .into_iter()
        .map(|value| {
            if let Some(id) = value.as_str() {
                return Ok(ModelInfo::detected(id));
            }
            serde_json::from_value(value).map_err(serde::de::Error::custom)
        })
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertModelInput {
    pub provider_id: String,
    #[serde(default)]
    pub original_id: Option<String>,
    pub id: String,
    pub display_name: Option<String>,
    pub family: Option<String>,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default)]
    pub output: Vec<String>,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub tool_call: bool,
    #[serde(default)]
    pub structured_output: bool,
    #[serde(default)]
    pub attachment: bool,
    #[serde(default)]
    pub multimodal: bool,
    #[serde(default)]
    pub cost: Option<ModelCost>,
    #[serde(default)]
    pub request: Option<UserRequestSpec>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProviderHeaderKind {
    #[default]
    Defined,
    Generated,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderHeader {
    pub name: String,
    #[serde(default)]
    pub kind: ProviderHeaderKind,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeneratedHeaderEntry {
    provider_id: String,
    name: String,
    pattern: String,
    value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    #[serde(default, skip_serializing, skip_deserializing)]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_api_key: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<ProviderHeader>,
    #[serde(default, deserialize_with = "deserialize_models")]
    pub models: Vec<ModelInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveProviderInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
    #[serde(default)]
    pub headers: Vec<ProviderHeader>,
    #[serde(default)]
    pub worker_cores: Option<u32>,
}

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("path resolution failed: {0}")]
    Path(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("http error: {0}")]
    Http(String),
    #[error("cannot reach server: {0}")]
    Unreachable(String),
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("request timed out after {0}s")]
    Timeout(u64),
    #[error("provider with id {0} not found")]
    NotFound(String),
    #[error("model id already exists: {0}")]
    Duplicate(String),
    #[error("api responded with status {status}: {body}")]
    ApiStatus { status: u16, body: String },
    #[error("{0}")]
    Crypto(String),
    #[error("{0}")]
    Invalid(String),
}

impl Serialize for ProviderError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(tag = "kind", rename_all = "camelCase")]
        enum Payload<'a> {
            Path { message: &'a str },
            Io { message: &'a str },
            Parse { message: &'a str },
            Http { message: &'a str },
            Unreachable { message: &'a str },
            InvalidUrl { message: &'a str },
            Timeout { seconds: u64 },
            NotFound { message: &'a str },
            Duplicate { message: &'a str },
            Crypto { message: &'a str },
            Invalid { message: &'a str },
            Api { status: u16, message: &'a str },
        }
        let payload = match self {
            Self::Path(m) => Payload::Path { message: m },
            Self::Io(m) => Payload::Io { message: m },
            Self::Parse(m) => Payload::Parse { message: m },
            Self::Http(m) => Payload::Http { message: m },
            Self::Unreachable(m) => Payload::Unreachable { message: m },
            Self::InvalidUrl(m) => Payload::InvalidUrl { message: m },
            Self::Timeout(seconds) => Payload::Timeout { seconds: *seconds },
            Self::NotFound(m) => Payload::NotFound { message: m },
            Self::Duplicate(m) => Payload::Duplicate { message: m },
            Self::Crypto(m) => Payload::Crypto { message: m },
            Self::Invalid(m) => Payload::Invalid { message: m },
            Self::ApiStatus { status, body } => Payload::Api {
                status: *status,
                message: body,
            },
        };
        payload.serialize(serializer)
    }
}

fn classify_send_error(err: reqwest::Error) -> ProviderError {
    if err.is_timeout() {
        ProviderError::Timeout(HTTP_TIMEOUT.as_secs())
    } else if err.is_builder() {
        let url = err.url().map(|u| u.to_string()).unwrap_or_default();
        ProviderError::InvalidUrl(url)
    } else if err.is_connect() {
        ProviderError::Unreachable(err.to_string())
    } else {
        ProviderError::Http(err.to_string())
    }
}

impl From<crate::secret::SecretError> for ProviderError {
    fn from(error: crate::secret::SecretError) -> Self {
        Self::Crypto(error.to_string())
    }
}

#[derive(Deserialize)]
struct OpenAiModelsResponse {
    data: Vec<OpenAiModel>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct OpenAiModel {
    id: String,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    max_tokens: Option<u64>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    multimodal: bool,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct OpenAiSingleModelResponse {
    id: String,
    #[serde(default)]
    #[allow(dead_code)]
    context_window: Option<u64>,
    #[serde(default)]
    #[allow(dead_code)]
    max_tokens: Option<u64>,
    #[serde(default)]
    #[allow(dead_code)]
    display_name: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    family: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    multimodal: bool,
}

#[derive(Deserialize)]
struct AnthropicModelsResponse {
    data: Vec<AnthropicModel>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct AnthropicModel {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    max_tokens: Option<u64>,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    family: Option<String>,
}

#[derive(Deserialize)]
struct GeminiModelsResponse {
    models: Vec<GeminiModel>,
}

#[derive(Deserialize)]
struct GeminiModel {
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    input_token_limit: Option<u64>,
    #[serde(default)]
    output_token_limit: Option<u64>,
    #[serde(default)]
    supported_generation_methods: Option<Vec<String>>,
}

fn providers_path(app: &AppHandle) -> Result<PathBuf, ProviderError> {
    crate::paths::config_file(app, PROVIDERS_FILE).map_err(ProviderError::Path)
}

async fn load(path: &Path) -> Result<Vec<Provider>, ProviderError> {
    match tokio::fs::read_to_string(path).await {
        Ok(data) if data.trim().is_empty() => Ok(Vec::new()),
        Ok(data) => serde_json::from_str(&data).map_err(|e| ProviderError::Parse(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(ProviderError::Io(e.to_string())),
    }
}

async fn save(path: &Path, providers: &[Provider]) -> Result<(), ProviderError> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| ProviderError::Io(e.to_string()))?;
    }
    let json =
        serde_json::to_string_pretty(providers).map_err(|e| ProviderError::Parse(e.to_string()))?;
    tokio::fs::write(path, json)
        .await
        .map_err(|e| ProviderError::Io(e.to_string()))?;
    Ok(())
}

async fn load_keys(path: &Path) -> Result<HashMap<String, String>, ProviderError> {
    match tokio::fs::read_to_string(path).await {
        Ok(data) if data.trim().is_empty() => Ok(HashMap::new()),
        Ok(data) => serde_json::from_str(&data).map_err(|e| ProviderError::Parse(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(e) => Err(ProviderError::Io(e.to_string())),
    }
}

async fn save_keys(path: &Path, keys: &HashMap<String, String>) -> Result<(), ProviderError> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| ProviderError::Io(e.to_string()))?;
    }
    let json =
        serde_json::to_string_pretty(keys).map_err(|e| ProviderError::Parse(e.to_string()))?;
    tokio::fs::write(path, json)
        .await
        .map_err(|e| ProviderError::Io(e.to_string()))?;
    crate::paths::set_user_private(path);
    Ok(())
}

fn secrets_dir(app: &AppHandle) -> Result<PathBuf, ProviderError> {
    crate::paths::app_data_dir(app).map_err(ProviderError::Path)
}

fn keys_path(app: &AppHandle) -> Result<PathBuf, ProviderError> {
    Ok(secrets_dir(app)?.join(PROVIDER_KEYS_FILE))
}

fn redact(mut provider: Provider) -> Provider {
    provider.has_api_key = provider
        .api_key
        .as_ref()
        .is_some_and(|key| !key.trim().is_empty());
    provider.api_key = None;
    provider
}

pub(crate) async fn load_all(app: &AppHandle) -> Result<Vec<Provider>, ProviderError> {
    let path = providers_path(app)?;
    let mut providers = load(&path).await?;
    let dir = secrets_dir(app)?;
    let key_blobs = load_keys(&keys_path(app)?).await?;
    let cipher = crate::secret::cipher(&dir)?;
    for provider in &mut providers {
        provider.api_key =
            crate::secret::open(cipher, key_blobs.get(&provider.id).map(String::as_str))?;
    }
    Ok(providers)
}

async fn save_all(app: &AppHandle, providers: &[Provider]) -> Result<(), ProviderError> {
    let path = providers_path(app)?;
    let dir = secrets_dir(app)?;
    let cipher = crate::secret::cipher(&dir)?;
    let mut stored = providers.to_vec();
    let mut keys = HashMap::new();
    for provider in &mut stored {
        provider.has_api_key = false;
        let sealed = match provider
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
        {
            None => None,
            Some(plain) => Some(crate::secret::seal(cipher, plain)?),
        };
        if let Some(blob) = sealed {
            keys.insert(provider.id.clone(), blob);
        }
        provider.api_key = None;
    }
    save_keys(&keys_path(app)?, &keys).await?;
    save(&path, &stored).await
}

pub(crate) fn http_client() -> Result<reqwest::Client, ProviderError> {
    reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .user_agent(concat!("k-agent/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| ProviderError::Http(e.to_string()))
}

pub(crate) fn attach_auth(
    req: reqwest::RequestBuilder,
    provider: &Provider,
) -> reqwest::RequestBuilder {
    let req = match provider.kind {
        ProviderKind::OpenAi => {
            if let Some(key) = provider.api_key.as_deref() {
                req.bearer_auth(key)
            } else {
                req
            }
        }
        ProviderKind::Anthropic => {
            if let Some(key) = provider.api_key.as_deref() {
                req.header("x-api-key", key)
                    .header("anthropic-version", "2023-06-01")
            } else {
                req
            }
        }
        ProviderKind::Gemini => req,
    };
    apply_provider_headers(req, provider)
}

pub(crate) fn apply_provider_headers(
    mut req: reqwest::RequestBuilder,
    provider: &Provider,
) -> reqwest::RequestBuilder {
    for header in &provider.headers {
        let value = match header.kind {
            ProviderHeaderKind::Defined => header.value.clone(),
            ProviderHeaderKind::Generated => match sample_header_pattern(&header.value) {
                Ok(value) => value,
                Err(_) => continue,
            },
        };
        req = req.header(header.name.as_str(), value);
    }
    req
}

pub(crate) fn bind_session_headers(
    app: Option<&AppHandle>,
    session_id: Option<&str>,
    provider: &mut Provider,
) -> Result<(), ProviderError> {
    if !provider
        .headers
        .iter()
        .any(|header| header.kind == ProviderHeaderKind::Generated)
    {
        return Ok(());
    }
    let path = match (app, session_id.map(str::trim).filter(|id| !id.is_empty())) {
        (Some(app), Some(session_id)) => Some(generated_store_path(app, session_id)?),
        _ => None,
    };
    provider.headers = resolve_generated_headers(path.as_deref(), &provider.id, &provider.headers)?;
    Ok(())
}

fn generated_store_path(app: &AppHandle, session_id: &str) -> Result<PathBuf, ProviderError> {
    let dir = crate::sessions::session_dir(app, session_id)
        .map_err(|err| ProviderError::Path(err.to_string()))?;
    Ok(dir.join(GENERATED_HEADERS_FILE))
}

fn generated_header_gate() -> std::sync::MutexGuard<'static, ()> {
    static GATE: OnceLock<Mutex<()>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

fn resolve_generated_headers(
    path: Option<&Path>,
    provider_id: &str,
    headers: &[ProviderHeader],
) -> Result<Vec<ProviderHeader>, ProviderError> {
    let _gate = path.map(|_| generated_header_gate());
    let mut entries = path.map(load_generated_entries).unwrap_or_default();
    let mut changed = false;
    let mut out = Vec::with_capacity(headers.len());
    for header in headers {
        if header.kind != ProviderHeaderKind::Generated {
            out.push(header.clone());
            continue;
        }
        let pattern = header.value.as_str();
        if let Some(found) = entries.iter().find(|entry| {
            entry.provider_id == provider_id
                && entry.name.eq_ignore_ascii_case(&header.name)
                && entry.pattern == pattern
        }) {
            out.push(ProviderHeader {
                name: header.name.clone(),
                kind: ProviderHeaderKind::Defined,
                value: found.value.clone(),
            });
            continue;
        }
        let value = sample_header_pattern(pattern)
            .map_err(|error| named_pattern_error(&header.name, error))?;
        if path.is_some() {
            entries.retain(|entry| {
                !(entry.provider_id == provider_id && entry.name.eq_ignore_ascii_case(&header.name))
            });
            entries.push(GeneratedHeaderEntry {
                provider_id: provider_id.to_string(),
                name: header.name.clone(),
                pattern: pattern.to_string(),
                value: value.clone(),
            });
            changed = true;
        }
        out.push(ProviderHeader {
            name: header.name.clone(),
            kind: ProviderHeaderKind::Defined,
            value,
        });
    }
    if changed {
        if let Some(path) = path {
            write_generated_entries(path, &entries)?;
        }
    }
    Ok(out)
}

fn load_generated_entries(path: &Path) -> Vec<GeneratedHeaderEntry> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    if raw.trim().is_empty() {
        return Vec::new();
    }
    serde_json::from_str(&raw).unwrap_or_default()
}

fn write_generated_entries(
    path: &Path,
    entries: &[GeneratedHeaderEntry],
) -> Result<(), ProviderError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| ProviderError::Io(err.to_string()))?;
    }
    let json = serde_json::to_string_pretty(entries)
        .map_err(|err| ProviderError::Parse(err.to_string()))?;
    std::fs::write(path, json).map_err(|err| ProviderError::Io(err.to_string()))
}

fn sample_header_pattern(pattern: &str) -> Result<String, ProviderError> {
    let matcher = regex::Regex::new(pattern)
        .map_err(|err| ProviderError::Invalid(format!("invalid header pattern: {err}")))?;
    // rand_regex rejects look-around. A sample is the whole value, so drop those and keep samples the real pattern accepts.
    let hir = regex_syntax::Parser::new()
        .parse(pattern)
        .map_err(|err| ProviderError::Invalid(format!("invalid header pattern: {err}")))?;
    let generator = rand_regex::Regex::with_hir(strip_header_looks(hir), HEADER_PATTERN_REPEAT)
        .map_err(|err| ProviderError::Invalid(format!("invalid header pattern: {err}")))?;
    let mut rng = rand::thread_rng();
    for _ in 0..HEADER_SAMPLE_TRIES {
        let value: String = rng.sample(&generator);
        if header_wire_ok(&value) && matcher.is_match(&value) {
            return Ok(value);
        }
    }
    Err(ProviderError::Invalid(
        "header pattern cannot produce a header value".into(),
    ))
}

fn strip_header_looks(hir: Hir) -> Hir {
    match hir.into_kind() {
        HirKind::Look(_) | HirKind::Empty => Hir::empty(),
        HirKind::Literal(lit) => Hir::literal(lit.0),
        HirKind::Class(class) => Hir::class(class),
        HirKind::Repetition(mut rep) => {
            rep.sub = Box::new(strip_header_looks(*rep.sub));
            Hir::repetition(rep)
        }
        HirKind::Capture(mut cap) => {
            cap.sub = Box::new(strip_header_looks(*cap.sub));
            Hir::capture(cap)
        }
        HirKind::Concat(subs) => Hir::concat(subs.into_iter().map(strip_header_looks).collect()),
        HirKind::Alternation(subs) => {
            Hir::alternation(subs.into_iter().map(strip_header_looks).collect())
        }
    }
}

fn named_pattern_error(name: &str, error: ProviderError) -> ProviderError {
    match error {
        ProviderError::Invalid(message) => ProviderError::Invalid(format!("{message}: {name}")),
        other => other,
    }
}

fn header_wire_ok(value: &str) -> bool {
    value.len() <= MAX_HEADER_VALUE
        && value
            .bytes()
            .all(|byte| byte == b'\t' || (0x20..=0x7e).contains(&byte))
}

fn normalize_headers(headers: Vec<ProviderHeader>) -> Result<Vec<ProviderHeader>, ProviderError> {
    if headers.len() > MAX_HEADERS {
        return Err(ProviderError::Invalid(format!(
            "at most {MAX_HEADERS} headers"
        )));
    }
    let mut seen = HashMap::new();
    let mut out = Vec::with_capacity(headers.len());
    for header in headers {
        let name = header.name.trim();
        let value = header.value.trim();
        if name.is_empty() && value.is_empty() {
            continue;
        }
        if !valid_header_name(name) {
            return Err(ProviderError::Invalid(format!(
                "invalid header name: {name}"
            )));
        }
        if value.len() > MAX_HEADER_VALUE
            || value.bytes().any(|byte| byte == b'\r' || byte == b'\n')
        {
            return Err(ProviderError::Invalid(format!(
                "invalid header value: {name}"
            )));
        }
        if header.kind == ProviderHeaderKind::Generated {
            if value.is_empty() {
                return Err(ProviderError::Invalid(format!(
                    "header pattern is empty: {name}"
                )));
            }
            sample_header_pattern(value).map_err(|error| named_pattern_error(name, error))?;
        }
        let key = name.to_ascii_lowercase();
        if seen.insert(key, ()).is_some() {
            return Err(ProviderError::Invalid(format!("duplicate header: {name}")));
        }
        out.push(ProviderHeader {
            name: name.to_string(),
            kind: header.kind,
            value: value.to_string(),
        });
    }
    Ok(out)
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_HEADER_NAME
        && name.bytes().all(|byte| {
            matches!(
                byte,
                b'!'
                    | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
                    | b'0'..=b'9'
                    | b'A'..=b'Z'
                    | b'a'..=b'z'
            )
        })
}

async fn fetch_models(provider: &Provider) -> Result<Vec<String>, ProviderError> {
    let client = http_client()?;
    let base = provider.base_url.trim_end_matches('/').to_string();

    match provider.kind {
        ProviderKind::OpenAi => {
            let url = format!("{base}/models");
            let req = client.get(&url);
            let resp = attach_auth(req, provider)
                .send()
                .await
                .map_err(classify_send_error)?;
            let status = resp.status();
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(ProviderError::ApiStatus {
                    status: status.as_u16(),
                    body,
                });
            }
            let body: OpenAiModelsResponse = resp
                .json()
                .await
                .map_err(|e| ProviderError::Parse(e.to_string()))?;
            Ok(body.data.into_iter().map(|m| m.id).collect())
        }
        ProviderKind::Anthropic => {
            let url = format!("{base}/v1/models");
            let req = client.get(&url);
            let resp = attach_auth(req, provider)
                .send()
                .await
                .map_err(classify_send_error)?;
            let status = resp.status();
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(ProviderError::ApiStatus {
                    status: status.as_u16(),
                    body,
                });
            }
            let body: AnthropicModelsResponse = resp
                .json()
                .await
                .map_err(|e| ProviderError::Parse(e.to_string()))?;
            Ok(body.data.into_iter().map(|m| m.id).collect())
        }
        ProviderKind::Gemini => {
            let url = match provider.api_key.as_deref() {
                Some(key) => format!("{base}/v1beta/models?key={key}"),
                None => format!("{base}/v1beta/models"),
            };
            let resp = attach_auth(client.get(&url), provider)
                .send()
                .await
                .map_err(classify_send_error)?;
            let status = resp.status();
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(ProviderError::ApiStatus {
                    status: status.as_u16(),
                    body,
                });
            }
            let body: GeminiModelsResponse = resp
                .json()
                .await
                .map_err(|e| ProviderError::Parse(e.to_string()))?;
            Ok(body
                .models
                .into_iter()
                .map(|m| {
                    m.name
                        .strip_prefix("models/")
                        .unwrap_or(&m.name)
                        .to_string()
                })
                .collect())
        }
    }
}

async fn fetch_model_details(provider: &Provider, model_id: &str) -> ModelInfo {
    let client = match http_client() {
        Ok(c) => c,
        Err(_) => return ModelInfo::detected(model_id),
    };
    let base = provider.base_url.trim_end_matches('/').to_string();

    match provider.kind {
        ProviderKind::OpenAi => {
            let url = format!("{base}/models/{model_id}");
            let resp = attach_auth(client.get(&url), provider).send().await;
            if let Ok(resp) = resp {
                if resp.status().is_success() {
                    if let Ok(detail) = resp.json::<OpenAiSingleModelResponse>().await {
                        let mut info = ModelInfo::detected(&detail.id);
                        info.context_window = detail.context_window.or(detail.max_tokens);
                        info.display_name = detail.display_name;
                        info.family = detail.family;
                        info.multimodal = detail.multimodal;
                        return info;
                    }
                } else {
                    let _ = resp.bytes().await;
                }
            }
            ModelInfo::detected(model_id)
        }
        ProviderKind::Anthropic => {
            let url = format!("{base}/v1/models/{model_id}");
            let resp = attach_auth(client.get(&url), provider).send().await;
            if let Ok(resp) = resp {
                if resp.status().is_success() {
                    if let Ok(detail) = resp.json::<AnthropicModel>().await {
                        let mut info = ModelInfo::detected(&detail.id);
                        info.context_window = detail.context_window;
                        info.max_output_tokens = detail.max_tokens;
                        info.display_name = detail.display_name;
                        info.family = detail.family;
                        return info;
                    }
                } else {
                    let _ = resp.bytes().await;
                }
            }
            ModelInfo::detected(model_id)
        }
        ProviderKind::Gemini => {
            let url = match provider.api_key.as_deref() {
                Some(key) => format!("{base}/v1beta/models/{model_id}?key={key}"),
                None => format!("{base}/v1beta/models/{model_id}"),
            };
            let resp = attach_auth(client.get(&url), provider).send().await;
            if let Ok(resp) = resp {
                if resp.status().is_success() {
                    if let Ok(detail) = resp.json::<GeminiModel>().await {
                        let multimodal = detail
                            .supported_generation_methods
                            .as_ref()
                            .map(|methods| {
                                methods
                                    .iter()
                                    .any(|m| m.contains("image") || m.contains("vision"))
                            })
                            .unwrap_or(false);
                        let mut info = ModelInfo::detected(model_id);
                        info.context_window = detail.input_token_limit;
                        info.max_output_tokens = detail.output_token_limit;
                        info.display_name = detail.display_name;
                        info.multimodal = multimodal;
                        return info;
                    }
                } else {
                    let _ = resp.bytes().await;
                }
            }
            ModelInfo::detected(model_id)
        }
    }
}

fn detail_concurrency(worker_cores: Option<u32>) -> usize {
    (worker_cores.unwrap_or(1) as usize).clamp(1, 64)
}

async fn fetch_all_model_details(
    provider: &Provider,
    model_ids: &[String],
    worker_cores: usize,
) -> Vec<ModelInfo> {
    let mut details = Vec::with_capacity(model_ids.len());
    let concurrency = worker_cores.max(1);
    for chunk in model_ids.chunks(concurrency) {
        let mut handles = Vec::with_capacity(chunk.len());
        for id in chunk {
            let provider = provider.clone();
            let model_id = id.clone();
            handles.push(tokio::spawn(async move {
                fetch_model_details(&provider, &model_id).await
            }));
        }
        for (id, handle) in chunk.iter().zip(handles) {
            match handle.await {
                Ok(info) => details.push(info),
                Err(_) => details.push(ModelInfo::detected(id)),
            }
        }
    }
    details
}

fn merge_models(previous: Vec<ModelInfo>, fetched: Vec<ModelInfo>) -> Vec<ModelInfo> {
    let mut previous_by_id: HashMap<String, ModelInfo> = previous
        .into_iter()
        .map(|model| (model.id.clone(), model))
        .collect();
    let mut merged = Vec::with_capacity(fetched.len());
    for mut model in fetched {
        if let Some(old) = previous_by_id.remove(&model.id) {
            if keep_local(&old) {
                merged.push(old);
                continue;
            }
            model.favorite = old.favorite;
        }
        merged.push(model);
    }
    for leftover in previous_by_id.into_values() {
        if keep_local(&leftover) {
            merged.push(leftover);
        }
    }
    merged
}

async fn enrich_models(
    app: &AppHandle,
    provider: &Provider,
    model_ids: &[String],
    previous: Vec<ModelInfo>,
    worker_cores: usize,
) -> Vec<ModelInfo> {
    let catalog = crate::catalog::load(app).await;
    let mut by_id: HashMap<String, ModelInfo> = HashMap::new();
    let mut missing = Vec::new();
    for id in model_ids {
        if catalog.lookup(id).is_some() {
            let mut model = ModelInfo::detected(id);
            catalog.apply(&mut model);
            by_id.insert(id.clone(), model);
        } else {
            missing.push(id.clone());
        }
    }
    if !missing.is_empty() {
        for mut model in fetch_all_model_details(provider, &missing, worker_cores).await {
            catalog.apply(&mut model);
            by_id.insert(model.id.clone(), model);
        }
    }
    let fetched = model_ids.iter().filter_map(|id| by_id.remove(id)).collect();
    merge_models(previous, fetched)
}

#[tauri::command]
pub async fn list_providers(app: AppHandle) -> Result<Vec<Provider>, ProviderError> {
    let mut providers = load_all(&app).await?;
    let catalog = crate::catalog::load(&app).await;
    for provider in &mut providers {
        for model in &mut provider.models {
            catalog.apply(model);
        }
    }
    Ok(providers.into_iter().map(redact).collect())
}

#[tauri::command]
pub async fn save_provider(
    app: AppHandle,
    input: SaveProviderInput,
) -> Result<Provider, ProviderError> {
    let mut providers = load_all(&app).await?;

    let id = input.id.unwrap_or_else(|| Uuid::new_v4().to_string());

    let existing_idx = providers.iter().position(|p| p.id == id);
    let now = Utc::now().timestamp();

    let previous_models = existing_idx
        .and_then(|idx| providers.get(idx).map(|provider| provider.models.clone()))
        .unwrap_or_default();
    let previous_key = existing_idx.and_then(|idx| providers[idx].api_key.clone());
    let api_key = if input.clear_api_key {
        None
    } else if let Some(key) = input
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        Some(key.to_string())
    } else {
        previous_key
    };

    let mut stored = Provider {
        id: id.clone(),
        name: input.name.trim().to_string(),
        kind: input.kind,
        base_url: input.base_url.trim().to_string(),
        api_key,
        has_api_key: false,
        headers: normalize_headers(input.headers)?,
        models: previous_models.clone(),
        last_synced_at: None,
    };

    let mut wire = stored.clone();
    bind_session_headers(None, None, &mut wire)?;
    let models_ids = fetch_models(&wire).await?;
    stored.models = enrich_models(
        &app,
        &wire,
        &models_ids,
        previous_models,
        detail_concurrency(input.worker_cores),
    )
    .await;
    stored.last_synced_at = Some(now);

    if let Some(idx) = existing_idx {
        providers[idx] = stored.clone();
    } else {
        providers.push(stored.clone());
    }
    save_all(&app, &providers).await?;
    Ok(redact(stored))
}

#[tauri::command]
pub async fn delete_provider(app: AppHandle, id: String) -> Result<(), ProviderError> {
    let mut providers = load_all(&app).await?;
    let before = providers.len();
    providers.retain(|p| p.id != id);
    if providers.len() == before {
        return Err(ProviderError::NotFound(id));
    }
    save_all(&app, &providers).await
}

#[tauri::command]
pub async fn refresh_provider_models(
    app: AppHandle,
    id: String,
    worker_cores: Option<u32>,
) -> Result<Provider, ProviderError> {
    let mut providers = load_all(&app).await?;
    let provider = providers
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| ProviderError::NotFound(id.clone()))?;

    let mut wire = provider.clone();
    bind_session_headers(None, None, &mut wire)?;
    let previous = wire.models.clone();
    let model_ids = fetch_models(&wire).await?;
    let models = enrich_models(
        &app,
        &wire,
        &model_ids,
        previous,
        detail_concurrency(worker_cores),
    )
    .await;
    provider.models = models;
    provider.last_synced_at = Some(Utc::now().timestamp());

    let updated = provider.clone();
    save_all(&app, &providers).await?;
    Ok(redact(updated))
}

/// The models the provider offers right now. The saved list is the fallback.
pub(crate) async fn provider_model_ids(provider: &Provider) -> Vec<String> {
    let saved: Vec<String> = provider
        .models
        .iter()
        .map(|model| model.id.clone())
        .collect();
    let mut wire = provider.clone();
    if bind_session_headers(None, None, &mut wire).is_err() {
        return saved;
    }
    match fetch_models(&wire).await {
        Ok(ids) if !ids.is_empty() => ids,
        _ => saved,
    }
}

/// Replace the models of a provider with the given ids, enriched with the catalog data.
pub(crate) async fn sync_models(
    app: &AppHandle,
    provider: &Provider,
    model_ids: &[String],
) -> Result<Provider, ProviderError> {
    let mut providers = load_all(app).await?;
    let index = providers
        .iter()
        .position(|item| item.id == provider.id)
        .ok_or_else(|| ProviderError::NotFound(provider.id.clone()))?;
    let mut wire = providers[index].clone();
    bind_session_headers(None, None, &mut wire)?;
    let previous = wire.models.clone();
    let models = enrich_models(app, &wire, model_ids, previous, detail_cores(app)).await;
    providers[index].models = models;
    providers[index].last_synced_at = Some(Utc::now().timestamp());
    save_all(app, &providers).await?;
    Ok(redact(providers[index].clone()))
}

/// The cores the model detail fetch may use. The setting wins over the hardware.
fn detail_cores(app: &AppHandle) -> usize {
    let configured = crate::load_ui_settings(app)
        .and_then(|settings| {
            settings
                .get("maxWorkerCores")
                .and_then(|value| value.as_u64())
        })
        .unwrap_or(0) as usize;
    let hardware = std::thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1);
    if configured == 0 {
        return hardware.min(16);
    }
    hardware.min(configured.max(1))
}

#[tauri::command]
pub async fn upsert_provider_model(
    app: AppHandle,
    input: UpsertModelInput,
) -> Result<Provider, ProviderError> {
    let mut providers = load_all(&app).await?;
    let provider = providers
        .iter_mut()
        .find(|p| p.id == input.provider_id)
        .ok_or_else(|| ProviderError::NotFound(input.provider_id.clone()))?;

    let id = input.id.trim().to_string();
    if id.is_empty() {
        return Err(ProviderError::Parse("model id is required".to_string()));
    }

    let original_id = input
        .original_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| id.clone());

    if provider
        .models
        .iter()
        .any(|model| model.id == id && model.id != original_id)
    {
        return Err(ProviderError::Duplicate(id));
    }

    let family = input
        .family
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned);
    let display_name = input
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned);
    let favorite = provider
        .models
        .iter()
        .find(|model| model.id == original_id)
        .map(|model| model.favorite)
        .unwrap_or(false);

    let mut next = provider
        .models
        .iter()
        .find(|model| model.id == original_id)
        .cloned()
        .unwrap_or_else(|| ModelInfo::detected(&id));
    next.id = id;
    next.context_window = input.context_window.filter(|value| *value > 0);
    next.max_output_tokens = input.max_output_tokens.filter(|value| *value > 0);
    next.display_name = display_name;
    next.family = family;
    next.input = clean_list(input.input);
    next.output = clean_list(input.output);
    next.reasoning = input.reasoning;
    next.tool_call = input.tool_call;
    next.structured_output = input.structured_output;
    next.attachment = input.attachment;
    next.multimodal = input.multimodal;
    next.cost = sanitize_cost(input.cost);
    next.source = ModelSource::Custom;
    next.user_edited = true;
    next.favorite = favorite;
    next.request = input.request.and_then(normalize_request);
    next.attachment_types = derive_attachment_types(&next.input, next.attachment);
    next.sync_multimodal();

    if let Some(existing) = provider
        .models
        .iter_mut()
        .find(|model| model.id == original_id)
    {
        *existing = next;
    } else {
        provider.models.push(next);
    }

    let updated = provider.clone();
    save_all(&app, &providers).await?;
    Ok(redact(updated))
}

#[tauri::command]
pub async fn delete_provider_model(
    app: AppHandle,
    id: String,
    model_id: String,
) -> Result<Provider, ProviderError> {
    let mut providers = load_all(&app).await?;
    let provider = providers
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| ProviderError::NotFound(id.clone()))?;

    let before = provider.models.len();
    provider.models.retain(|model| model.id != model_id);
    if provider.models.len() == before {
        return Err(ProviderError::NotFound(model_id));
    }

    let updated = provider.clone();
    save_all(&app, &providers).await?;
    Ok(redact(updated))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshSingleModelInput {
    pub id: String,
    pub model_id: String,
}

#[tauri::command]
pub async fn refresh_single_model(
    app: AppHandle,
    input: RefreshSingleModelInput,
) -> Result<Provider, ProviderError> {
    let mut providers = load_all(&app).await?;
    let provider = providers
        .iter_mut()
        .find(|p| p.id == input.id)
        .ok_or_else(|| ProviderError::NotFound(input.id.clone()))?;

    let favorite = provider
        .models
        .iter()
        .find(|model| model.id == input.model_id)
        .map(|model| {
            if model.user_edited {
                None
            } else {
                Some(model.favorite)
            }
        });
    if matches!(favorite, Some(None)) {
        return Ok(redact(provider.clone()));
    }
    let favorite = favorite.flatten().unwrap_or(false);

    let mut detail = fetch_model_details(provider, &input.model_id).await;
    crate::catalog::load(&app).await.apply(&mut detail);
    detail.favorite = favorite;
    if let Some(existing) = provider.models.iter_mut().find(|m| m.id == input.model_id) {
        *existing = detail;
    } else {
        provider.models.push(detail);
    }

    let updated = provider.clone();
    save_all(&app, &providers).await?;
    Ok(redact(updated))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetFavoriteInput {
    pub id: String,
    pub model_id: String,
    pub favorite: bool,
}

#[tauri::command]
pub async fn set_model_favorite(
    app: AppHandle,
    input: SetFavoriteInput,
) -> Result<Provider, ProviderError> {
    let mut providers = load_all(&app).await?;
    let provider = providers
        .iter_mut()
        .find(|p| p.id == input.id)
        .ok_or_else(|| ProviderError::NotFound(input.id.clone()))?;

    let model = provider
        .models
        .iter_mut()
        .find(|model| model.id == input.model_id)
        .ok_or(ProviderError::NotFound(input.model_id))?;
    model.favorite = input.favorite;

    let updated = provider.clone();
    save_all(&app, &providers).await?;
    Ok(redact(updated))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../.tmp/header-gen")
            .join(name);
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn generated(name: &str, pattern: &str) -> ProviderHeader {
        ProviderHeader {
            name: name.to_string(),
            kind: ProviderHeaderKind::Generated,
            value: pattern.to_string(),
        }
    }

    #[test]
    fn missing_kind_deserializes_as_defined() {
        let header: ProviderHeader =
            serde_json::from_str(r#"{"name":"X-Test","value":"abc"}"#).unwrap();
        assert_eq!(header.kind, ProviderHeaderKind::Defined);
        assert_eq!(header.value, "abc");
    }

    #[test]
    fn generated_value_sticks_to_one_store() {
        let dir = scratch("reuse");
        let path = dir.join("generated-headers.json");
        let headers = vec![generated("X-Client", "[0-9a-f]{16}")];
        let first = resolve_generated_headers(Some(&path), "prov", &headers).unwrap();
        let second = resolve_generated_headers(Some(&path), "prov", &headers).unwrap();
        assert_eq!(first[0].kind, ProviderHeaderKind::Defined);
        assert_eq!(first[0].value, second[0].value);
        let matcher = regex::Regex::new("^[0-9a-f]{16}$").unwrap();
        assert!(matcher.is_match(&first[0].value));
        let other = dir.join("other.json");
        let third = resolve_generated_headers(Some(&other), "prov", &headers).unwrap();
        assert_ne!(first[0].value, third[0].value);
    }

    #[test]
    fn pattern_change_stores_a_new_value() {
        let dir = scratch("pattern");
        let path = dir.join("generated-headers.json");
        let first =
            resolve_generated_headers(Some(&path), "prov", &[generated("X-Client", "[0-9]{8}")])
                .unwrap();
        let second =
            resolve_generated_headers(Some(&path), "prov", &[generated("X-Client", "[a-f]{8}")])
                .unwrap();
        assert!(regex::Regex::new("^[0-9]{8}$")
            .unwrap()
            .is_match(&first[0].value));
        assert!(regex::Regex::new("^[a-f]{8}$")
            .unwrap()
            .is_match(&second[0].value));
        assert_ne!(first[0].value, second[0].value);
    }

    #[test]
    fn defined_header_is_copied_and_does_not_write_a_store() {
        let dir = scratch("defined");
        let path = dir.join("generated-headers.json");
        let headers = vec![ProviderHeader {
            name: "X-Trace".into(),
            kind: ProviderHeaderKind::Defined,
            value: "keep-me".into(),
        }];
        let resolved = resolve_generated_headers(Some(&path), "prov", &headers).unwrap();
        assert_eq!(resolved, headers);
        assert!(!path.exists());
    }

    #[test]
    fn invalid_pattern_is_rejected() {
        let error = normalize_headers(vec![generated("X-Client", "(")]).unwrap_err();
        assert!(matches!(error, ProviderError::Invalid(_)));
    }

    #[test]
    fn anchored_session_pattern_generates_a_match() {
        let resolved = resolve_generated_headers(
            None,
            "prov",
            &[generated("x-opencode-session", r"^ses_[0-9a-f]{64}$")],
        )
        .unwrap();
        let matcher = regex::Regex::new(r"^ses_[0-9a-f]{64}$").unwrap();
        assert!(
            matcher.is_match(&resolved[0].value),
            "{}",
            resolved[0].value
        );
    }

    #[test]
    fn word_boundary_pattern_generates_a_match() {
        let resolved = resolve_generated_headers(
            None,
            "prov",
            &[generated("x-opencode-session", r"^\bses_[0-9a-f]{8}\b$")],
        )
        .unwrap();
        let matcher = regex::Regex::new(r"^\bses_[0-9a-f]{8}\b$").unwrap();
        assert!(
            matcher.is_match(&resolved[0].value),
            "{}",
            resolved[0].value
        );
    }
}
