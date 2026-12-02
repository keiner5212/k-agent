# fetch_url

Read one public page or text file and return the text the model can use.

## Does

- Reads one public URL. HTTPS and port 443 by default. Public HTTP on port 80 is accepted only when `httpFetchEnabled` is on. Loopback, private hosts, and IP literals stay refused.
- Resolves the host before every request and refuses a name that points to an internal or private address. The address that is checked is the address that is used.
- Returns at most 100000 tokens per call, or the tokens left in the context window of the caller, whichever is smaller. The agent and the subagent each have their own window.
- Caches the whole response for 6 hours. A response that does not fit stays in the cache and the error names the `offset` and `limit` to read it in sections.
- Returns an HTML page as title (max 300 chars), description (max 500), main text, and up to 8 outbound links. Outbound links follow the same HTTP policy as the fetch.
- Reads a text file as its content. The file type comes from the content type, and from the URL extension when the server sends none. JSON, XML, YAML, TOML, CSV, and source files are text.
- Decodes HTML entities and walks the DOM. Drops nav, footer, header, script, style, figures, and embed images before reading text.
- Picks the main block from `main`, `article`, or common article containers, then walks the DOM. Nested tags stay intact.
- Renders a short script shell once in WebKit when the static extract is thin. That text is what the next hours of calls return.
- Jitters 50 to 250 ms before each GET so requests are not perfectly periodic. Retries one transient response (`408`, `429`, `500`, `502`, `503`, `504`).

## Does not

- Fetch IP literals, private hosts, or metadata hostnames. Use `read` for a workspace file.
- Render a page more than once. A second fetch inside the 6 hours returns the cache. Do not call it again to get more text.
- Cache negative results. A failed fetch retries on the next call.
- Read binary content. An image, a PDF, or an archive errors out with `fetch_url cannot read binary content.`.
- Keep more than 400000 tokens of one response. The rest is cut and the cache keeps what came.
- Allow redirects to private hosts. The redirect target is re-validated against the same HTTPS and SSRF rules as the initial URL.
- Read a page through the browser renderer when the host is not public. The browser has no host policy of its own, so the renderer is skipped for those hosts.

## Options

| Name     | Type    | Required | Default | Notes                                                                                                                                                                     |
| -------- | ------- | -------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `url`    | string  | yes      | -       | Public URL. HTTPS and port 443 by default. Public HTTP on port 80 only when HTTP fetch is enabled. Credentials, IP literals, loopback, and private hostnames are refused. |
| `offset` | integer | no       | 1       | 1-based line to start at. Only for a cached response that does not fit in one call.                                                                                       |
| `limit`  | integer | no       | all     | Max lines to return. Only for a cached response that does not fit in one call.                                                                                            |

## Response

| Field         | Type    | Notes                                                                                                                                                                    |
| ------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `url`         | string  | Canonical URL after redirects.                                                                                                                                           |
| `title`       | string  | Up to 300 chars; prefers `og:title`, falls back to `<title>` then `<h1>`. For a text file this is the file name.                                                         |
| `description` | string  | Up to 500 chars; prefers `meta description` / `og:description`, falls back to first paragraph over 80 chars. Empty for a text file.                                      |
| `content`     | string  | The main text of the page, or the whole text file. Multi-line block.                                                                                                     |
| `offset`      | integer | The first line of the returned section.                                                                                                                                  |
| `lines`       | integer | The number of lines in the cached response.                                                                                                                              |
| `links`       | string  | Up to 8 article links, formatted as `- text (url)` lines. Skips `javascript:`, `http://`, image files, and chrome labels such as `Enlarge Image`. Empty for a text file. |

See `response.toon` for the concrete wire shape the LLM sees.

## Errors

- `fetch_url requires a non-empty \`url\`.`: argument missing or blank.
- `fetch_url URL exceeds 2048 chars.`
- `fetch_url URL has leading or trailing whitespace.`
- `fetch_url URL contains control characters.`
- `fetch_url only accepts HTTP and HTTPS URLs.`
- `fetch_url HTTP is disabled. Enable HTTP fetch in settings.`
- `fetch_url only accepts the default port (443 for HTTPS, 80 for HTTP).`
- `fetch_url URL must not carry credentials.`
- `fetch_url refused: internal or private hostname.` / `IP literals are not allowed.`
- `fetch_url refused: the host resolves to an internal or private address.`
- `fetch_url exceeded the redirect hop limit.`
- `fetch_url rate limited.` (HTTP 429 after the retry)
- `fetch_url page refused the request.` (HTTP 401, 402, 403, 407, 451)
- `fetch_url cannot read binary content. Fetch a text or HTML URL.`
- `fetch_url response exceeded 400000 tokens.`
- `fetch_url response needs N tokens and exceeds the limit of M tokens for this agent.` The response stays cached for 6 hours. The message names the `offset` and the `limit` that fit.
- `fetch_url offset N is past the end of the cached response (L lines).`
- `fetch_url page temporarily unavailable.` (HTTP 502/503/504 after the retry)
- `fetch_url request timed out.` (12 s timeout)

## Source

`src-tauri/src/tools/fetch_url.rs` - entry point: `FetchUrlTool::execute()` (sync, errors out for the async path only). Async entry: `execute_async()`. Browser session in the same file. DOM reader in `src-tauri/src/tools/tool-utils/readable.rs`.
