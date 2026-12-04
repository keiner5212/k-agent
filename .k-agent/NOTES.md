# Workspace notes

- MCP tool wire names: Rust mints `mcp_{server}_{tool}` in src-tauri/src/mcp_client.rs; the TS mirror is `mcpToolWire` / `mcpToolRefs` in src/lib/mcp-servers.ts. Change one, change the other.
- User wants small UI fixes done without a design pass: reuse the existing styles.
- React gives every handler its own `defaultPrevented`. A handler bound in two places in the tree needs `event.nativeEvent.defaultPrevented` to see that the first one already ran.
- k-agent keeps panics and webview errors in `crash.log` in the app data dir. The app leaves the terminal, so that file is the only crash record.
- `fetch_url` resolves the host and refuses a private address, and the WebKit renderer is skipped for a host that is not public.
- A file revision that does not exist is not an empty file. The change bar counts a net only when the revision exists and holds that one path.
- pnpm 11 reads its settings from pnpm-workspace.yaml, not .npmrc. The `minimum-release-age` line in .npmrc is dead, so the effective window is the 24h default.
- The graphics stack is picked when the process starts. Settings that need it (hardware acceleration, GPU) are read from settings.json in Rust before the webview exists, so a change lands on the next start.
- `src-tauri/catalog/models.json` has mixed formatting (arrays inline and expanded, mixed escapes). Rewriting the file is a 57k line diff, so patch the entries you change.
- The catalog agent prompt (src-tauri/src/catalog_agent.rs) follows the prompt enhancer style: a role line, then tagged sections. The chat prompts keep the per model shape from `shape_for`.
- An attachment id is the hash of its bytes (Rust `content_id` in src-tauri/src/attachments.rs) and a pasted name carries the same digest (TS `contentDigest`). The same content is one attachment, and the composer store dedupes by id.
- The settings live in the app data dir, not in `~/.k-agent`. The old `~/.k-agent/settings.json` is dead and the cache sweep removes it.
- The line counts and the file diffs run in Rust (src-tauri/src/diff.rs, the `similar` crate). The TypeScript diff and its LCS are gone.
- The `sleep` tool waits up to 900 seconds and ends early when the turn is cancelled.
- The shipped mermaid checker cannot be rebuilt: `scripts/mermaid-check.mjs` is gone and the npm script runs the esbuild native binary through node. `src-tauri/resources/mermaid-check.cjs` still carries mermaid 12.0.0 and dompurify 3.4.14.
