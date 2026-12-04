# Example: a typical chat turn

This directory contains a 1:1 example of the inputs and outputs of a
typical chat turn: the exact system prompt that the frontend sends to
Rust for the LLM, and the exact tool call / tool result formats that
Rust emits.

This is documentation, not generated. It must be kept in sync with:

- `src/lib/agent-system.ts` (`composeAgentSystem`).
- `src/lib/response-language.ts` (`composeSystemWithLanguage`).
- `src-tauri/src/chat.rs` (`openai_messages`, `emit_chunk`,
  `emit_tool_call`, round loop).
- `src-tauri/src/tools/*.rs` (`toon_doc` outputs).

## Scenario

- Force-response-language is on (`en`). XML tags.
- Desktop host: workspace `/home/ada/src/k-agent`, Debian, shell `/bin/zsh`.
- `~/.k-agent/AGENTS.md` and `<workspace>/AGENTS.md` both have text.
- Agent `build` has global skills `code-review` and `tauri-v2`.
- The workspace has a local skill `commit`.
- None of those skills are loaded yet.
- Other agents: `plan` and `designer`. One MCP tool: `mcp_github_search_code`.
- Workspace memory is on. `page_shot` is on.

## Files

- [`system-prompt.md`](./system-prompt.md) - the exact `system` text.
- [`system-prompt.html`](./system-prompt.html) - the same text, each block marked with its source.
- [`tool-stats/<tool>/`](./tool-stats/) - one folder per tool with its
  `README.md` (hand-written spec), `response.toon` (a real example
  response in the wire format), `input.json` (the exact arguments of that
  run), and `stats.md` (performance metrics).
