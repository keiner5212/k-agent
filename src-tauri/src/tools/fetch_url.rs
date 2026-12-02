use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::utils::user_agent::user_agent_for_week;

use super::{toon_doc, Tool, ToolContext, ToolDisplay, ToolOutcome, ToolSpec, ToonValue};

pub const NAME: &str = "fetch_url";

const DESCRIPTION: &str = "Read one public page or text file. One call returns at most 100000 tokens, or the tokens left in the context of this agent or subagent, whichever is smaller. A response that does not fit is cached and the error says how to read it in sections with offset and limit. HTML pages come back as title, short text, and up to 8 links. Text files come back as the file content. HTTPS by default. Public HTTP is allowed only when HTTP fetch is enabled in settings. Loopback and private hosts stay blocked. A repeat of the same URL within 6 hours is served from cache. A short script shell is rendered once. Do not fetch that URL again to get more text. Use after internet_search, or when a URL is already known. This does not search the web.";

const FALLBACK_CHROME_MAJOR: &str = "153";
const FALLBACK_CHROME_FULL_VERSION: &str = "153.0.6903.58";

/// Tokens one call may return. The room left in the caller context can lower it.
const MAX_TOKENS: u64 = 100_000;
/// Token ceiling for one response. The rest is cut and the cache keeps what came.
const MAX_RESPONSE_TOKENS: u64 = 400_000;
/// The memory guard for one response. It follows the token ceiling.
const MAX_RESPONSE_BYTES: usize = (MAX_RESPONSE_TOKENS as usize) * 4;
/// Characters the HTML reader keeps. The token cap decides what the model sees.
const MAX_PARSED_CHARS: usize = 1_600_000;
/// A cached body larger than this is not worth keeping.
const MAX_CACHE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 16;
const TIMEOUT_MS: u64 = 12_000;
const MAX_HOPS: usize = 4;
const CACHE_TTL_SECS: u64 = 6 * 3_600;

const ACCESS_DENIED_STATUS: &[u16] = &[401, 402, 403, 407, 451];
const RETRYABLE_STATUS: &[u16] = &[408, 429, 500, 502, 503, 504];

const BLOCKED_HOSTS: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "metadata.google.internal",
    "metadata.google.com",
    "instance-data",
    "kubernetes.default",
    "kubernetes.default.svc",
];

const BLOCKED_SUFFIXES: &[&str] = &[
    ".localhost",
    ".local",
    ".internal",
    ".localdomain",
    ".intranet",
    ".lan",
];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FetchArgs {
    url: String,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedResponse {
    title: String,
    description: String,
    content: String,
    links: Vec<CachedLink>,
    cached_at_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedLink {
    href: String,
    text: String,
}

pub struct FetchUrlTool;

impl Tool for FetchUrlTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: NAME,
            description: DESCRIPTION,
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "Public URL to fetch. HTTPS by default. Public HTTP is accepted only when HTTP fetch is enabled in settings. Default ports only. Credentials, IP literals, loopback, and private or metadata hostnames are refused."
                    },
                    "offset": {
                        "type": "integer",
                        "description": "1-based line to start at. Only for a cached response that does not fit in one call."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Max lines to return. Only for a cached response that does not fit in one call."
                    }
                },
                "required": ["url"]
            }),
        }
    }

    fn execute(&self, args: &Value, _ctx: &ToolContext<'_>) -> ToolOutcome {
        match parse_args(args) {
            Ok(_) => super::context_error(None, "fetch_url must run on the async dispatch path."),
            Err(message) => super::context_error(None, &message),
        }
    }
}

pub async fn execute_async(arguments: &str, ctx: &ToolContext<'_>) -> ToolOutcome {
    let args = match parse_args_str(arguments) {
        Ok(args) => args,
        Err(message) => return super::context_error(None, &message),
    };
    match fetch(&args, ctx).await {
        Ok(result) => ToolOutcome {
            text: result,
            display: ToolDisplay {
                kind: super::TOOL_KIND_CONTEXT.to_string(),
                ..ToolDisplay::default()
            },
            snapshot: None,
            image_png: None,
            file: None,
        },
        Err(message) => super::context_error(Some(&args.url), &message),
    }
}

async fn fetch(args: &FetchArgs, ctx: &ToolContext<'_>) -> Result<String, String> {
    let policy = fetch_policy(ctx.app);
    let canonical = canonicalize_url_with(&args.url, policy)?;
    let cap = token_cap(ctx);
    let body = match read_cache(ctx.app, &canonical) {
        Some(body) => body,
        None => {
            let body = fetch_body(&canonical, policy, ctx).await?;
            if !body.content.trim().is_empty() {
                write_cache(ctx.app, &canonical, &body);
            }
            body
        }
    };
    serve(&canonical, &body, args.offset, args.limit, cap)
}

/// Fetch the page and extract its text. The cache keeps the whole body.
async fn fetch_body(
    canonical: &str,
    policy: FetchPolicy,
    ctx: &ToolContext<'_>,
) -> Result<CachedResponse, String> {
    let session = BrowserSession::with_policy("en-US", policy);
    let fetched = session.get_any(canonical, "none", None).await?;
    let kind = body_kind(&fetched.content_type, &fetched.final_url);
    match kind {
        BodyKind::Binary => {
            Err("fetch_url cannot read binary content. Fetch a text or HTML URL.".into())
        }
        BodyKind::Text => Ok(CachedResponse {
            title: file_name_of(&fetched.final_url),
            description: String::new(),
            content: fetched.body.clone(),
            links: Vec::new(),
            cached_at_secs: now_secs(),
        }),
        BodyKind::Html => {
            let parsed = ContentParser::parse_with(
                &fetched.body,
                &fetched.final_url,
                policy,
                MAX_PARSED_CHARS,
            );
            let mut cached = CachedResponse {
                title: parsed.title.clone(),
                description: parsed.description.clone(),
                content: parsed.content.clone(),
                links: parsed
                    .links
                    .iter()
                    .map(|link| CachedLink {
                        href: link.href.clone(),
                        text: link.text.clone(),
                    })
                    .collect(),
                cached_at_secs: now_secs(),
            };
            if needs_rendered_text(&fetched.body, &cached.content) {
                if let Some(app) = ctx.app {
                    // The browser has no host policy of its own.
                    if host_is_public(&fetched.final_url).await {
                        if let Ok(rendered) =
                            crate::browser::read_page_text(app, &fetched.final_url).await
                        {
                            let rendered_len = rendered.text.trim().chars().count();
                            if rendered_len > cached.content.trim().chars().count() {
                                if !rendered.title.trim().is_empty() {
                                    cached.title = rendered.title;
                                }
                                cached.content =
                                    rendered.text.chars().take(MAX_PARSED_CHARS).collect();
                                if !rendered.links.is_empty() {
                                    cached.links = rendered
                                        .links
                                        .into_iter()
                                        .take(8)
                                        .map(|(href, text)| CachedLink { href, text })
                                        .collect();
                                }
                            }
                        }
                    }
                }
            }
            Ok(cached)
        }
    }
}

/// Return the part of the cached body that fits. The rest stays in the cache.
fn serve(
    url: &str,
    body: &CachedResponse,
    offset: Option<usize>,
    limit: Option<usize>,
    cap: u64,
) -> Result<String, String> {
    let lines: Vec<&str> = body.content.split('\n').collect();
    let total = lines.len();
    let start = offset.unwrap_or(1).max(1);
    if start > total {
        return Err(format!(
            "fetch_url offset {start} is past the end of the cached response ({total} lines)."
        ));
    }
    let end = match limit {
        Some(limit) => start.saturating_add(limit).saturating_sub(1).min(total),
        None => total,
    };
    let section = lines[start - 1..end].join("\n");
    let tokens = u64::from(crate::skills::estimate_tokens(&section));
    if tokens > cap {
        let fits = if tokens == 0 {
            total as u64
        } else {
            (total as u64).saturating_mul(cap) / tokens
        };
        let fits = usize::try_from(fits.max(1)).unwrap_or(1).min(total);
        return Err(format!(
            "fetch_url response needs {tokens} tokens and exceeds the limit of {cap} tokens for this agent. It stays cached for 6 hours. Call fetch_url again with the same url, offset {start} and a limit of {fits} to read it in sections. The cached response has {total} lines."
        ));
    }
    Ok(render(url, body, &section, start, total))
}

/// Tokens this response may use. The agent and the subagent have their own window.
fn token_cap(ctx: &ToolContext<'_>) -> u64 {
    MAX_TOKENS.min(ctx.context_room_tokens.unwrap_or(MAX_TOKENS))
}

pub(crate) fn needs_rendered_text(html: &str, content: &str) -> bool {
    if content.trim().chars().count() >= 400 {
        return false;
    }
    let lower = html.to_ascii_lowercase();
    if !lower.contains("<script") {
        return false;
    }
    lower.contains("id=\"root\"")
        || lower.contains("id='root'")
        || lower.contains("id=\"app\"")
        || lower.contains("id='app'")
        || content.trim().is_empty()
}

fn render(url: &str, body: &CachedResponse, section: &str, offset: usize, total: usize) -> String {
    let mut fields: Vec<(&str, ToonValue<'_>)> = Vec::new();
    fields.push(("url", ToonValue::Str(url)));
    fields.push(("title", ToonValue::Str(&body.title)));
    if !body.description.is_empty() {
        fields.push(("description", ToonValue::Str(&body.description)));
    }
    fields.push(("content", ToonValue::Block(section)));
    fields.push(("offset", ToonValue::Int(offset as i64)));
    fields.push(("lines", ToonValue::Int(total as i64)));
    let mut links = String::new();
    for (index, link) in body.links.iter().enumerate() {
        if index > 0 {
            links.push('\n');
        }
        links.push_str(&format!("- {} ({})", link.text, link.href));
    }
    fields.push(("links", ToonValue::Block(&links)));
    toon_doc(&fields)
}

#[derive(Clone, Copy)]
pub struct FetchPolicy {
    pub allow_http: bool,
}

impl FetchPolicy {
    pub fn public_https() -> Self {
        Self { allow_http: false }
    }
}

pub fn fetch_policy(app: Option<&tauri::AppHandle>) -> FetchPolicy {
    let allow_http = app
        .and_then(crate::load_ui_settings)
        .and_then(|settings| {
            settings
                .get("httpFetchEnabled")
                .and_then(|value| value.as_bool())
        })
        .unwrap_or(false);
    FetchPolicy { allow_http }
}

#[cfg(test)]
pub fn canonicalize_url(raw: &str) -> Result<String, String> {
    canonicalize_url_with(raw, FetchPolicy::public_https())
}

pub fn canonicalize_url_with(raw: &str, policy: FetchPolicy) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(r"fetch_url requires a non-empty `url`.".into());
    }
    if trimmed.len() > 2048 {
        return Err("fetch_url URL exceeds 2048 chars.".into());
    }
    if trimmed != raw {
        return Err("fetch_url URL has leading or trailing whitespace.".into());
    }
    if raw.chars().any(|c| c.is_control()) || raw.contains('\\') {
        return Err("fetch_url URL contains control characters.".into());
    }
    let parsed =
        reqwest::Url::parse(trimmed).map_err(|_| "fetch_url URL is not parseable.".to_string())?;
    match parsed.scheme() {
        "https" => {}
        "http" if policy.allow_http => {}
        "http" => {
            return Err("fetch_url HTTP is disabled. Enable HTTP fetch in settings.".into());
        }
        _ => return Err("fetch_url only accepts HTTP and HTTPS URLs.".into()),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("fetch_url URL must not carry credentials.".into());
    }
    if parsed.port().is_some() {
        return Err("fetch_url only accepts the default port (443 for HTTPS, 80 for HTTP).".into());
    }
    let host = bare_host(parsed.host_str().unwrap_or(""));
    if host.is_empty() || host.contains('%') {
        return Err("fetch_url URL has an invalid hostname.".into());
    }
    if is_blocked_host(&host) {
        return Err("fetch_url refused: internal or private hostname.".into());
    }
    if is_ip_literal(&host) {
        return Err("fetch_url refused: IP literals are not allowed.".into());
    }
    Ok(parsed.as_str().to_string())
}

fn bare_host(hostname: &str) -> String {
    let lower = hostname.to_lowercase();
    let trimmed = lower.trim_end_matches('.');
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_blocked_host(host: &str) -> bool {
    if BLOCKED_HOSTS.contains(&host) {
        return true;
    }
    BLOCKED_SUFFIXES
        .iter()
        .any(|suffix| host == suffix.trim_start_matches('.') || host.ends_with(suffix))
}

fn is_ip_literal(host: &str) -> bool {
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    if host.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    if let Some(rest) = host.strip_prefix("0x").or_else(|| host.strip_prefix("0X")) {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit()) {
            return true;
        }
    }
    if !host.is_empty() && host.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return true;
    }
    false
}

/// An address a public page can live on. Everything else stays inside the machine.
fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_global_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_global_v4(v4);
            }
            let segments = v6.segments();
            let unique_local = (segments[0] & 0xfe00) == 0xfc00;
            let link_local = (segments[0] & 0xffc0) == 0xfe80;
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || unique_local
                || link_local)
        }
    }
}

fn is_global_v4(v4: Ipv4Addr) -> bool {
    let octets = v4.octets();
    let carrier_grade = octets[0] == 100 && (octets[1] & 0xc0) == 64;
    !(v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_unspecified()
        || v4.is_multicast()
        || carrier_grade
        || octets[0] == 0)
}

async fn resolve_host(host: &str) -> Result<Vec<SocketAddr>, String> {
    let target = format!("{host}:0");
    let addrs = tokio::task::spawn_blocking(move || {
        target
            .to_socket_addrs()
            .map(|iter| iter.collect::<Vec<SocketAddr>>())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    Ok(addrs)
}

/// Refuses a host that points back into the machine or into a private network.
struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs = resolve_host(&host).await.map_err(|error| {
                Box::new(std::io::Error::other(error)) as Box<dyn std::error::Error + Send + Sync>
            })?;
            if addrs.is_empty() {
                return Err(std::io::Error::other("fetch_url could not resolve the host.").into());
            }
            if addrs.iter().any(|addr| !is_global_ip(addr.ip())) {
                return Err(std::io::Error::other(
                    "fetch_url refused: the host resolves to an internal or private address.",
                )
                .into());
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// True when the URL points at a host the public internet can reach.
pub async fn host_is_public(url: &str) -> bool {
    let Some(parsed) = reqwest::Url::parse(url).ok() else {
        return false;
    };
    let Some(host) = parsed.host_str().map(bare_host) else {
        return false;
    };
    if host.is_empty() || is_blocked_host(&host) || is_ip_literal(&host) {
        return false;
    }
    match resolve_host(&host).await {
        Ok(addrs) => !addrs.is_empty() && addrs.iter().all(|addr| is_global_ip(addr.ip())),
        Err(_) => false,
    }
}

pub fn allows_result_url_with(raw: &str, policy: FetchPolicy) -> bool {
    canonicalize_url_with(raw, policy).is_ok()
}

#[derive(Debug)]
pub struct FetchedPage {
    pub body: String,
    pub content_type: String,
    pub final_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyKind {
    Html,
    Text,
    Binary,
}

const TEXT_EXTENSIONS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "rst",
    "json",
    "jsonl",
    "ndjson",
    "xml",
    "yaml",
    "yml",
    "toml",
    "csv",
    "tsv",
    "js",
    "mjs",
    "cjs",
    "jsx",
    "ts",
    "tsx",
    "html",
    "htm",
    "css",
    "scss",
    "sass",
    "less",
    "py",
    "rs",
    "go",
    "java",
    "kt",
    "kts",
    "swift",
    "c",
    "h",
    "cc",
    "cpp",
    "hpp",
    "cs",
    "rb",
    "php",
    "pl",
    "lua",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "sql",
    "graphql",
    "gql",
    "proto",
    "ini",
    "cfg",
    "conf",
    "env",
    "properties",
    "lock",
    "svelte",
    "vue",
    "patch",
    "diff",
    "log",
    "tex",
];

fn body_kind(content_type: &str, url: &str) -> BodyKind {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime.contains("text/html") || mime.contains("application/xhtml+xml") {
        return BodyKind::Html;
    }
    if mime.is_empty() {
        return if is_text_path(url) {
            BodyKind::Text
        } else {
            BodyKind::Html
        };
    }
    if mime.starts_with("text/")
        || mime.contains("json")
        || mime.contains("xml")
        || mime.contains("javascript")
        || mime.contains("ecmascript")
        || mime.contains("yaml")
        || mime.contains("toml")
        || mime.contains("graphql")
        || mime.contains("csv")
        || mime.contains("markdown")
        || mime.contains("x-sh")
        || mime.contains("x-httpd-php")
        || mime.contains("sql")
    {
        return BodyKind::Text;
    }
    BodyKind::Binary
}

fn is_text_path(url: &str) -> bool {
    let path = reqwest::Url::parse(url)
        .map(|parsed| parsed.path().to_ascii_lowercase())
        .unwrap_or_default();
    let name = path.rsplit('/').next().unwrap_or("").to_string();
    if matches!(
        name.as_str(),
        "dockerfile" | "makefile" | "license" | "readme"
    ) {
        return true;
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    TEXT_EXTENSIONS.contains(&ext)
}

fn file_name_of(url: &str) -> String {
    let path = reqwest::Url::parse(url)
        .map(|parsed| parsed.path().to_string())
        .unwrap_or_default();
    path.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("page")
        .to_string()
}

pub struct BrowserSession {
    client: reqwest::Client,
    lang: String,
    policy: FetchPolicy,
}

impl BrowserSession {
    pub fn new(lang: &str) -> Self {
        Self::with_policy(lang, FetchPolicy::public_https())
    }

    pub fn with_policy(lang: &str, policy: FetchPolicy) -> Self {
        let user_agent = user_agent_for_week(std::time::SystemTime::now());
        let client = reqwest::Client::builder()
            .user_agent(user_agent)
            .timeout(Duration::from_millis(TIMEOUT_MS))
            .redirect(reqwest::redirect::Policy::none())
            .cookie_store(true)
            .gzip(true)
            .brotli(true)
            .zstd(true)
            .dns_resolver(Arc::new(PublicResolver))
            .build()
            .expect("reqwest client must build");
        Self {
            client,
            lang: lang.to_string(),
            policy,
        }
    }

    pub async fn get(
        &self,
        url: &str,
        site: &'static str,
        referer: Option<String>,
    ) -> Result<FetchedPage, String> {
        self.request(url, site, referer, true).await
    }

    pub async fn get_any(
        &self,
        url: &str,
        site: &'static str,
        referer: Option<String>,
    ) -> Result<FetchedPage, String> {
        self.request(url, site, referer, false).await
    }

    async fn request(
        &self,
        url: &str,
        site: &'static str,
        referer: Option<String>,
        require_html: bool,
    ) -> Result<FetchedPage, String> {
        let canonical = canonicalize_url_with(url, self.policy)?;
        let mut current = canonical;
        let mut current_site: &'static str = site;
        let mut current_referer = referer;
        let mut retries_left: u8 = 1;
        let mut hops = 0usize;
        loop {
            if hops > MAX_HOPS {
                return Err("fetch_url exceeded the redirect hop limit.".into());
            }
            hops += 1;
            let delay_ms: u64 = 50 + (random_ms() % 200) as u64;
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let request = self.client.get(&current).headers(navigation_headers(
                current_site,
                current_referer.as_deref(),
                &self.lang,
            ));
            let response = match request.send().await {
                Ok(resp) => resp,
                Err(error) => {
                    if error.is_timeout() {
                        if retries_left > 0 {
                            retries_left -= 1;
                            let backoff_ms: u64 = 1500 + (random_ms() % 1500) as u64;
                            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                            continue;
                        }
                        return Err("fetch_url request timed out.".into());
                    }
                    return Err(format!("fetch_url request failed: {error}"));
                }
            };
            let status = response.status().as_u16();
            if RETRYABLE_STATUS.contains(&status) {
                if retries_left > 0 {
                    retries_left -= 1;
                    let backoff_ms: u64 = 1500 + (random_ms() % 1500) as u64;
                    tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                    continue;
                }
                if status == 429 {
                    return Err("fetch_url rate limited.".into());
                }
                return Err("fetch_url page temporarily unavailable.".into());
            }
            if (300..400).contains(&status) {
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string);
                let Some(location) = location else {
                    return Err("fetch_url redirect had no Location.".into());
                };
                let next = reqwest::Url::parse(&location)
                    .or_else(|_| {
                        reqwest::Url::parse(&current).and_then(|base| base.join(&location))
                    })
                    .map_err(|_| "fetch_url redirect target was unparseable.")?;
                let next_canonical = canonicalize_url_with(next.as_str(), self.policy)?;
                let next_parsed = reqwest::Url::parse(&next_canonical)
                    .map_err(|_| "fetch_url redirect target URL.".to_string())?;
                let host = bare_host(
                    reqwest::Url::parse(&current)
                        .map_err(|_| "fetch_url redirect base URL.".to_string())?
                        .host_str()
                        .unwrap_or(""),
                );
                let next_host = bare_host(next_parsed.host_str().unwrap_or(""));
                let same_host = next_host == host;
                let referer = if same_host {
                    Some(current.clone())
                } else {
                    let origin = reqwest::Url::parse(&current)
                        .ok()
                        .map(|u| {
                            let scheme = u.scheme();
                            let host = u.host_str().unwrap_or("");
                            format!("{scheme}://{host}")
                        })
                        .filter(|s| !s.is_empty());
                    origin.map(|origin| format!("{origin}/"))
                };
                current = next_canonical;
                current_site = if same_host {
                    "same-origin"
                } else {
                    "cross-site"
                };
                current_referer = referer;
                continue;
            }
            if ACCESS_DENIED_STATUS.contains(&status) {
                return Err("fetch_url page refused the request.".into());
            }
            if !(200..300).contains(&status) {
                return Err(format!("fetch_url HTTP {status}."));
            }
            let content_type = response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_lowercase();
            if require_html
                && !content_type.contains("text/html")
                && !content_type.contains("application/xhtml+xml")
            {
                return Err("fetch_url page is not HTML.".into());
            }
            let mut body = Vec::new();
            let mut response = response;
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|error| format!("fetch_url read body: {error}"))?
            {
                if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                    return Err(format!(
                        "fetch_url response exceeded {MAX_RESPONSE_TOKENS} tokens."
                    ));
                }
                body.extend_from_slice(&chunk);
            }
            let body = String::from_utf8_lossy(&body).to_string();
            if body.trim().is_empty() {
                return Err("fetch_url response body was empty.".into());
            }
            return Ok(FetchedPage {
                body,
                content_type,
                final_url: current,
            });
        }
    }
}

fn random_ms() -> u32 {
    use std::time::SystemTime;
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0)
}

fn navigation_headers(
    site: &'static str,
    referer: Option<&str>,
    lang: &str,
) -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    let user_agent = user_agent_for_week(std::time::SystemTime::now());
    let (chrome_major, chrome_full) = ua_versions(&user_agent);
    let sec_ch_ua = format!(
        "\"Google Chrome\";v=\"{}\", \"Chromium\";v=\"{}\", \"Not.A/Brand\";v=\"24\"",
        chrome_major, chrome_major
    );
    let sec_ch_ua_full = format!(
        "\"Google Chrome\";v=\"{}\", \"Chromium\";v=\"{}\", \"Not.A/Brand\";v=\"24.0.0.0\"",
        chrome_full, chrome_full
    );
    let sec_ch_ua_platform = platform_token(&user_agent);
    let accept_language = if lang == "en" {
        "en,en;q=0.9".to_string()
    } else {
        let primary = lang.split('-').next().unwrap_or(lang);
        if primary == "en" {
            format!("{lang},en;q=0.9")
        } else {
            format!("{lang},{primary};q=0.9,en;q=0.8")
        }
    };
    insert(&mut headers, "sec-ch-ua", &sec_ch_ua);
    insert(&mut headers, "sec-ch-ua-mobile", "?0");
    insert(&mut headers, "sec-ch-ua-platform", &sec_ch_ua_platform);
    insert(&mut headers, "sec-ch-ua-platform-version", "\"15.0.0\"");
    insert(&mut headers, "sec-ch-ua-arch", "\"x86\"");
    insert(&mut headers, "sec-ch-ua-bitness", "\"64\"");
    insert(&mut headers, "sec-ch-ua-model", "");
    insert(&mut headers, "sec-ch-ua-full-version-list", &sec_ch_ua_full);
    insert(&mut headers, "sec-gpc", "1");
    insert(&mut headers, "dnt", "1");
    insert(&mut headers, "upgrade-insecure-requests", "1");
    insert(&mut headers, "user-agent", &user_agent);
    insert(
        &mut headers,
        "accept",
        "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7",
    );
    insert(&mut headers, "sec-fetch-site", site);
    insert(&mut headers, "sec-fetch-mode", "navigate");
    insert(&mut headers, "sec-fetch-user", "?1");
    insert(&mut headers, "sec-fetch-dest", "document");
    insert(&mut headers, "accept-language", &accept_language);
    insert(&mut headers, "accept-encoding", "gzip, deflate, br, zstd");
    insert(&mut headers, "priority", "u=0, i");
    insert(&mut headers, "cache-control", "no-cache");
    insert(&mut headers, "pragma", "no-cache");
    if let Some(referer) = referer {
        insert(&mut headers, "referer", referer);
    }
    headers
}

/// Extract the major Chrome version and full Chrome version from a UA
/// string of the shape `... Chrome/X.Y.Z.W Safari/...`. Returns the hard
/// fallback if Chrome is not present (rare - all generated UAs include it).
fn ua_versions(user_agent: &str) -> (String, String) {
    let after_chrome = match user_agent.split_once("Chrome/") {
        Some((_, rest)) => rest,
        None => {
            return (
                FALLBACK_CHROME_MAJOR.to_string(),
                FALLBACK_CHROME_FULL_VERSION.to_string(),
            )
        }
    };
    let version = after_chrome.split_whitespace().next().unwrap_or("");
    let major = version
        .split('.')
        .next()
        .unwrap_or(FALLBACK_CHROME_MAJOR)
        .to_string();
    if major.is_empty() {
        (
            FALLBACK_CHROME_MAJOR.to_string(),
            FALLBACK_CHROME_FULL_VERSION.to_string(),
        )
    } else {
        (major.clone(), version.to_string())
    }
}

fn platform_token(user_agent: &str) -> String {
    if user_agent.contains("Windows NT") {
        "\"Windows\"".to_string()
    } else if user_agent.contains("Macintosh") {
        "\"macOS\"".to_string()
    } else if user_agent.contains("Linux") || user_agent.contains("X11") {
        "\"Linux\"".to_string()
    } else {
        "\"Windows\"".to_string()
    }
}

fn insert(headers: &mut reqwest::header::HeaderMap, key: &'static str, value: &str) {
    let Ok(name) = reqwest::header::HeaderName::from_bytes(key.as_bytes()) else {
        return;
    };
    let Ok(value) = reqwest::header::HeaderValue::from_str(value) else {
        return;
    };
    headers.insert(name, value);
}

fn parse_args(args: &Value) -> Result<(), String> {
    let url = args.get("url").and_then(Value::as_str).unwrap_or("");
    if url.is_empty() {
        return Err(r"fetch_url requires a string `url`.".into());
    }
    Ok(())
}

fn parse_args_str(arguments: &str) -> Result<FetchArgs, String> {
    let value: Value = serde_json::from_str(arguments)
        .map_err(|_| "fetch_url arguments must be a JSON object.".to_string())?;
    parse_args(&value)?;
    let url = value
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| r"fetch_url requires a string `url`.".to_string())?
        .to_string();
    let offset = value
        .get("offset")
        .and_then(Value::as_u64)
        .map(|value| value as usize);
    let limit = value
        .get("limit")
        .and_then(Value::as_u64)
        .map(|value| value as usize);
    Ok(FetchArgs { url, offset, limit })
}

fn now_secs() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cache_root(app: Option<&tauri::AppHandle>) -> Option<std::path::PathBuf> {
    super::tool_cache_dir(app, "fetch-url")
}

fn cache_key(canonical: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    canonical.hash(&mut hasher);
    format!("{:016x}.json", hasher.finish())
}

fn read_cache(app: Option<&tauri::AppHandle>, canonical: &str) -> Option<CachedResponse> {
    let root = cache_root(app)?;
    let path = root.join(cache_key(canonical));
    let raw = std::fs::read_to_string(&path).ok()?;
    let cached: CachedResponse = serde_json::from_str(&raw).ok()?;
    if now_secs().saturating_sub(cached.cached_at_secs) > CACHE_TTL_SECS {
        return None;
    }
    Some(cached)
}

fn write_cache(app: Option<&tauri::AppHandle>, canonical: &str, cached: &CachedResponse) {
    let Some(root) = cache_root(app) else { return };
    let path = root.join(cache_key(canonical));
    let Ok(text) = serde_json::to_string(cached) else {
        return;
    };
    if text.len() > MAX_CACHE_BYTES {
        return;
    }
    prune_cache(&root);
    let _ = std::fs::write(&path, text);
}

/// Keep the cache from growing without a bound.
fn prune_cache(root: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        files.push((modified, entry.path()));
    }
    if files.len() <= MAX_CACHE_ENTRIES {
        return;
    }
    files.sort_by_key(|(modified, _)| *modified);
    let excess = files.len() - MAX_CACHE_ENTRIES;
    for (_, path) in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

pub struct ContentParser;

#[derive(Debug, Default)]
pub struct ParsedPage {
    pub title: String,
    pub description: String,
    pub content: String,
    pub links: Vec<ParsedLink>,
}

#[derive(Debug, Clone)]
pub struct ParsedLink {
    pub href: String,
    pub text: String,
}

impl ContentParser {
    #[cfg(test)]
    pub fn parse(html: &str, base_url: &str) -> ParsedPage {
        if html.trim().is_empty() {
            return ParsedPage::default();
        }
        super::tool_utils::readable::parse_with(
            html,
            base_url,
            FetchPolicy::public_https(),
            super::tool_utils::readable::MAX_CONTENT_LENGTH,
        )
    }

    pub fn parse_with(
        html: &str,
        base_url: &str,
        policy: FetchPolicy,
        max_content_length: usize,
    ) -> ParsedPage {
        if html.trim().is_empty() {
            return ParsedPage::default();
        }
        super::tool_utils::readable::parse_with(html, base_url, policy, max_content_length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_an_empty_script_shell() {
        let html =
            "<html><body><div id=\"root\"></div><script src=\"/app.js\"></script></body></html>";
        assert!(needs_rendered_text(html, ""));
        assert!(!needs_rendered_text(html, &"x".repeat(400)));
        assert!(!needs_rendered_text(
            "<p>A short note.</p>",
            "A short note."
        ));
    }

    #[test]
    fn canonicalize_url_rejects_non_https() {
        assert!(canonicalize_url("http://example.com").is_err());
        assert!(canonicalize_url("ftp://example.com").is_err());
    }

    #[test]
    fn http_public_urls_need_the_setting() {
        let policy = FetchPolicy { allow_http: true };
        assert_eq!(
            canonicalize_url_with("http://example.com/a", policy).unwrap(),
            "http://example.com/a"
        );
        assert!(canonicalize_url_with("http://localhost:3000/", policy).is_err());
        assert!(canonicalize_url_with("http://127.0.0.1/", policy).is_err());
        assert!(canonicalize_url_with("https://10.0.0.1/", policy).is_err());
    }

    #[test]
    fn canonicalize_url_rejects_credentials() {
        assert!(canonicalize_url("https://user:pass@example.com").is_err());
    }

    #[test]
    fn canonicalize_url_rejects_non_default_port() {
        assert!(canonicalize_url("https://example.com:8443").is_err());
    }

    #[test]
    fn canonicalize_url_rejects_blocked_hosts() {
        assert!(canonicalize_url("https://localhost/path").is_err());
        assert!(canonicalize_url("https://metadata.google.internal").is_err());
        assert!(canonicalize_url("https://service.lan/path").is_err());
    }

    #[test]
    fn canonicalize_url_rejects_ip_literals() {
        assert!(canonicalize_url("https://127.0.0.1").is_err());
        assert!(canonicalize_url("https://[::1]").is_err());
        assert!(canonicalize_url("https://0x7f000001").is_err());
    }

    #[test]
    fn canonicalize_url_accepts_normal_https() {
        let canonical = canonicalize_url("https://example.com/path").unwrap();
        assert_eq!(canonical, "https://example.com/path");
    }

    #[test]
    fn parses_full_html_document() {
        let html = r#"<!DOCTYPE html><html><head>
            <title>Example Domain</title>
            <meta name="description" content="This domain is for use in illustrative examples.">
        </head><body>
        <article>
        <p>This domain is for use in illustrative examples in documents. You may use this
        domain in literature without prior coordination or asking for permission.</p>
        <a href="https://example.com/more">More detail</a>
        <a href="http://example.com/insecure">Insecure</a>
        <a href="javascript:alert(1)">Bad</a>
        </article></body></html>"#;
        let parsed = ContentParser::parse(html, "https://example.com/");
        assert_eq!(parsed.title, "Example Domain");
        assert!(parsed.description.contains("illustrative examples"));
        assert!(parsed.content.contains("illustrative examples"));
        let hrefs: Vec<&str> = parsed.links.iter().map(|l| l.href.as_str()).collect();
        assert!(
            hrefs.contains(&"https://example.com/more"),
            "expected `https://example.com/more` in {hrefs:?}"
        );
        assert_eq!(parsed.links.len(), 1);
        assert_eq!(parsed.links[0].href, "https://example.com/more");
    }

    #[test]
    fn keeps_article_text_past_the_first_closing_tag() {
        let html = r#"<!DOCTYPE html><html><head>
            <title>What Is Cancer? - NCI</title>
            <meta property="og:title" content="What Is Cancer?">
            <meta name="description" content="Explanations about what cancer is, how cancer cells differ from normal cells, and genetic changes that cause cancer to grow and spread.">
        </head><body>
        <header><nav><a href="https://www.cancer.gov/about-cancer">About Cancer</a></nav></header>
        <main id="main-content"><article>
            <h1>What Is Cancer?</h1>
            <div class="cgdp-embed-image"><p>A dividing breast cancer cell.</p>
            <a href="https://www.cancer.gov/sites/a.jpg">Enlarge Image</a></div>
            <p>Cancer is a disease in which some of the body's cells grow uncontrollably and spread to other parts of the body.</p>
            <p>Cancer can start almost anywhere in the human body, which is made up of trillions of cells.</p>
            <a href="https://www.cancer.gov/about-cancer/understanding/statistics">Cancer Statistics</a>
        </article></main>
        </body></html>"#;
        let parsed = ContentParser::parse(
            html,
            "https://www.cancer.gov/about-cancer/understanding/what-is-cancer",
        );
        assert_eq!(parsed.title, "What Is Cancer?");
        assert!(parsed.description.contains("how cancer cells differ"));
        assert!(parsed.content.contains("grow uncontrollably"));
        assert!(!parsed.content.contains("dividing breast cancer cell"));
        let hrefs: Vec<&str> = parsed.links.iter().map(|link| link.href.as_str()).collect();
        assert!(hrefs.iter().any(|href| href.contains("statistics")));
        assert!(hrefs.iter().all(|href| !href.ends_with(".jpg")));
    }

    #[test]
    fn navigation_headers_have_full_chrome_set() {
        let headers = navigation_headers("none", None, "en-US");
        assert!(headers.contains_key("sec-ch-ua"));
        assert!(headers.contains_key("sec-ch-ua-full-version-list"));
        assert!(headers.contains_key("sec-gpc"));
        assert!(headers.contains_key("dnt"));
        assert!(headers.contains_key("accept-encoding"));
        assert!(headers.contains_key("priority"));
        assert!(headers.contains_key("user-agent"));
    }

    #[test]
    #[ignore]
    fn parses_probed_cancer_page() {
        let html = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../.tmp/k-agent-probe/cancer.html"),
        )
        .expect("probe html");
        let parsed = ContentParser::parse(
            &html,
            "https://www.cancer.gov/about-cancer/understanding/what-is-cancer",
        );
        assert!(
            parsed.content.contains("grow uncontrollably"),
            "{:.400}",
            parsed.content
        );
        assert!(parsed.content.len() > 800, "{}", parsed.content.len());
        assert!(parsed
            .links
            .iter()
            .all(|link| !link.text.eq_ignore_ascii_case("Enlarge Image")));
    }
}
