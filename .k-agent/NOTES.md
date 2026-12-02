# Workspace notes

- MCP tool wire names: Rust mints `mcp_{server}_{tool}` in src-tauri/src/mcp_client.rs; the TS mirror is `mcpToolWire` / `mcpToolRefs` in src/lib/mcp-servers.ts. Change one, change the other.
- User wants small UI fixes done without a design pass: reuse the existing styles.
- React gives every handler its own `defaultPrevented`. A handler bound in two places in the tree needs `event.nativeEvent.defaultPrevented` to see that the first one already ran.
- k-agent keeps panics and webview errors in `crash.log` in the app data dir. The app leaves the terminal, so that file is the only crash record.
- `fetch_url` resolves the host and refuses a private address, and the WebKit renderer is skipped for a host that is not public.
- A file revision that does not exist is not an empty file. The change bar counts a net only when the revision exists and holds that one path.
- pnpm 11 reads its settings from pnpm-workspace.yaml, not .npmrc. The `minimum-release-age` line in .npmrc is dead, so the effective window is the 24h default.
- The graphics stack is picked when the process starts. Settings that need it (hardware acceleration, GPU) are read from settings.json in Rust before the webview exists, so a change lands on the next start.
