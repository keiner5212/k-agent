export type AgentContextKind = "global" | "builtin";

export type AgentSkillKind = "global";

export const AGENT_TOOL_IDS = [
  "skill",
  "read",
  "write",
  "edit",
  "glob",
  "ask_user",
  "create_folder",
  "delete",
  "fetch_url",
  "internet_search",
  "page_shot",
  "todowrite",
  "bash",
  "background",
  "grep",
  "apply_patch",
  "lsp",
  "task",
  "diagram",
  "sleep",
] as const;

export type AgentToolId = (typeof AGENT_TOOL_IDS)[number];

export const PLAN_AGENT_TOOL_IDS: readonly AgentToolId[] = [
  "skill",
  "read",
  "glob",
  "ask_user",
  "todowrite",
  "internet_search",
  "fetch_url",
  "grep",
  "lsp",
];

export const CHAT_TOOL_DESCRIPTIONS: Record<AgentToolId, string> = {
  skill:
    "Load one skill's instructions by name before following that skill. Returns the SKILL.md body and its directory. Use when a listed skill matches the task.",
  read: "Read a file. Each text line is `N: ` plus the file line. The `N: ` prefix is not file text. Prefer one read of the needed range over many tiny slices. Path absolute or workspace-relative. Outside the workspace, waits for the user to allow or deny. Use this instead of cat, head, tail, or wc. A missing path returns an error that names the path.",
  write:
    "Create a new file or replace an entire file. To change part of an existing file, use edit. Outside the workspace, waits for the user to allow or deny. format defaults on. Set format false only when this call must not reformat.",
  edit: "Exact string replace.\nTwo shapes. Never both in one call. Both shapes write nothing.\nOne replacement: only filePath, oldString, newString, and optional replaceAll. Do not send edits.\nMany replacements: only edits. Each item has its own filePath, oldString, newString, and optional replaceAll. Do not also send top-level filePath, oldString, newString, or replaceAll. Top-level filePath is not a directory for the array.\noldString and newString are file text. Copy the file text, not the read line numbers. Not a diff hunk. Include the indentation that is in the file. A miss returns the exact file lines.\nThe call fails if oldString is missing or appears more than once, unless replaceAll is true. The error says which.\nCopy oldString from a read of that file in this turn, large enough to be unique, small enough to be exact.\nnewString is the full replacement of that span, not a patch line with + or -.\nAll edits are checked before any file is written. A bad item leaves every file unchanged.\nPaths outside the workspace wait for the user.\nformat defaults on. Set format false only when this call must not reformat.",
  glob: "List a directory, or find files by name. pattern is optional: *.rs matches any depth. At most 200 pattern hits. Skips node_modules, .git, target, dist, and other dependency, cache, and build directories. Still lists .github and .agents. Other names starting with . are skipped. Outside the workspace, waits for the user to allow or deny. Use this instead of ls, find, or tree.",
  ask_user:
    "Ask the user when any part of the request is unclear or you would otherwise assume it. Do not guess. 1 to 4 questions. Blocks until they answer. Put the option you would have assumed first. Free text is on unless allowFreeText is false.",
  create_folder:
    "Create a directory at an absolute or workspace-relative path. Outside the workspace, waits for the user to allow or deny. Idempotent.",
  delete:
    "Delete a file or empty directory. Outside the workspace, waits for the user to allow or deny. The deleted file's line count is subtracted from the context counter.",
  fetch_url:
    "Read one public page or text file. One call returns at most 100000 tokens, or the tokens left in the context of this agent or subagent, whichever is smaller. A response that does not fit is cached and the error says how to read it in sections with offset and limit. HTML pages come back as title, short text, and up to 8 links. Text files come back as the file content. HTTPS by default. Repeat URLs within 6 hours come from cache. A short script shell is rendered once. Do not fetch that URL again to get more text. Loopback and private hosts stay blocked. Use after internet_search, or when a URL is already known.",
  internet_search:
    "Find current public URLs. Snippets are at most 160 characters. Do not answer from a snippet. Call fetch_url on the one best URL before you answer. Do not fetch every result. Repeat queries within 1 hour come from cache.",
  page_shot:
    "Capture one viewport of a page that is already being served. http or https, including localhost. One shot per review. Do not retry with another host, a taller window, or a new selector when the image is blank or unchanged. A blank image is a capture miss, not the page design. Height is the window (max 1200), not the document. A URL hash scrolls that section into the window. Optional localStorage and sessionStorage are {key, value} lists applied before the page script runs. Optional cookies are {name, value} plus optional domain, path, secure, and httpOnly, set before the first request. Start a server with background. It is killed when the turn ends. Do not use bash for that.",
  todowrite:
    "Replace the session todo list. Send the full list every call. No ids. Each item is content, status (pending, in_progress, completed, cancelled), and priority (high, medium, low). At most one in_progress. An empty array clears the list. A bad field returns an error that names the item index and the allowed values. Use for multi-step work. Skip it for one straightforward step.",
  bash: "Run one shell command in the workspace and wait for it to finish. description is required on every call, including safe, allowed, and blocked commands: one short sentence, what this command does and why. Exact blocked commands never run. Exact allowed commands skip the prompt. Destructive commands, real file redirects, and non-local network commands wait for the user. 2>&1 and redirects to /dev/null do not ask. curl to localhost, 127.0.0.1, or ::1 does not ask for a local read (silent, head, fail, timeout, header, literal body, or output to /dev/null). Any other curl flag, a config file, a proxy, an upload, a redirect, or a second command waits for the user. Do not start a dev server here. Use background for a process that must stay up until the turn ends. Do not kill a pid returned by background. That process is stopped when the turn ends. Do not edit, write, move, or delete files with bash. Use write, edit, apply_patch, create_folder, and delete. A shell write cannot be rewound. If a tool is not enabled, tell the user they may have switched agents. Do not use &, nohup, or disown. Do not list, read, search, write, edit, or delete files here. Use glob, read, grep, write, edit, create_folder, and delete. bash is for install, build, test, and git.",
  background:
    "Start one command and keep it until this turn ends, then kill it. Use this for a dev server or preview. Do not append &, nohup, or disown. The command is the process itself, for example npm run dev. Returns the pid and the first output. The process is killed when the turn ends. Do not kill that pid. Do not use bash to stop it. Start it again on a later turn if it is still needed.",
  grep: "Search file contents with ripgrep. pattern is a regex. path defaults to the workspace. The glob argument on this call includes only matching paths (a leading ! excludes). filesOnly returns paths and skips line text. There is no count argument. The response count is the total. matches is a sample of at most 100 lines, or 100 paths when filesOnly. Skips the same directories as glob, including node_modules. Still searches .github and .agents. Uses the configured worker cores. Use this instead of grep or rg in bash.",
  apply_patch:
    "Apply one patch that adds, updates, or deletes several files. All files are checked before any write. Update hunks need context lines. One exact span in one file still uses edit. format defaults on. Set format false only when this call must not reformat.",
  lsp: "Ask the installed language server for a definition, references, hover, or symbols. line and character are 1-based. If no server is installed for the file, the error says so.",
  task: "Hand a multi-step read-only side job to another saved agent and wait for its result text. The child keeps that agent's skills and personality. Its tools are the read-only subagent set, not the tools saved for main mode. It cannot ask the user, edit the plan, write files, or run a command that changes state. If the result asks a question, resolve it and call task again. Do not use this for one read, one grep, or one edit.",
  diagram:
    "Write one Mermaid diagram from a full brief. Pass the picture in words. Do not write Mermaid yourself. Paste the returned source in a mermaid fence and do not edit it. If status is error, say the diagram did not parse.",
  sleep:
    "Wait without doing anything, up to 15 minutes. Use it when the answer depends on something that takes time. The wait ends early when the turn is cancelled.",
};

export const MAX_AGENT_SKILLS = 10;
export const MAX_AGENT_PERSONALITY_LINES = 200;

export const personalityLineCount = (text: string): number => {
  if (text.length === 0) return 0;
  return text.split("\n").length;
};

export const clampPersonality = (text: string): string => {
  if (text.length === 0) return "";
  const lines = text.split("\n");
  if (lines.length <= MAX_AGENT_PERSONALITY_LINES) return text;
  return lines.slice(0, MAX_AGENT_PERSONALITY_LINES).join("\n");
};

export type AgentSkillRef = {
  kind: AgentSkillKind;
  id: string;
};

export type AgentMeta = {
  id: string;
  path: string;
  name: string;
  description: string;
  personality: string;
  estimatedTokens: number;
  skills: AgentSkillRef[];
  tools: string[];
};

export type AgentContext = {
  kind: AgentContextKind;
  path: string;
  agents: AgentMeta[];
};

export const agentKey = (kind: AgentContextKind, id: string): string => `${kind}:${id}`;

export const parseAgentKey = (value: string): { kind: AgentContextKind; id: string } | null => {
  const sep = value.indexOf(":");
  if (sep <= 0) return null;
  const kind = value.slice(0, sep);
  const id = value.slice(sep + 1);
  if ((kind !== "global" && kind !== "builtin") || id.length === 0) return null;
  return { kind, id };
};

export const skillRefKey = (skill: AgentSkillRef): string => `${skill.kind}/${skill.id}`;
