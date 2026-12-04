import i18n from "@/i18n";
import { SLASH_COMMANDS } from "@/lib/slash-commands";
import { AGENT_TOOL_IDS, CHAT_TOOL_DESCRIPTIONS } from "@/types/agents";

const firstSentence = (text: string): string => {
  const flat = text.replace(/\s+/g, " ").trim();
  const stop = flat.indexOf(". ");
  return stop > 0 ? flat.slice(0, stop + 1) : flat;
};

const commandDescription = (descriptionKey: string, descriptionText?: string): string => {
  if (descriptionText && descriptionText.length > 0) return descriptionText;
  const resolved = i18n.t(descriptionKey);
  return typeof resolved === "string" ? resolved : descriptionKey;
};

/**
 * The help the `/help` command sends to the chat. It is the app reference the
 * agent answers questions about k-agent with.
 */
export const buildHelpDocument = (): string => {
  const lines: string[] = [];
  lines.push("# k-agent help");
  lines.push("");
  lines.push(
    "This is the reference for the desktop app the user is running. Use it to answer questions about k-agent.",
  );
  lines.push("");
  lines.push("## Slash commands");
  lines.push("");
  for (const command of SLASH_COMMANDS) {
    lines.push(
      `- \`/${command.name}\`: ${commandDescription(command.descriptionKey, command.descriptionText)}`,
    );
  }
  lines.push("");
  lines.push("## Tools");
  lines.push("");
  for (const id of AGENT_TOOL_IDS) {
    lines.push(`- \`${id}\`: ${firstSentence(CHAT_TOOL_DESCRIPTIONS[id])}`);
  }
  lines.push("");
  lines.push("## The app");
  lines.push("");
  lines.push(
    "- The composer sends the message to the selected model. The agent dropdown picks the agent, the button next to it opens the request options, and the switch next to that turns the allow-all mode on for the chat.",
  );
  lines.push(
    "- The tool permission prompt has three answers: allow one tool for the chat, allow every tool for the chat, or deny.",
  );
  lines.push(
    "- Settings holds the app generation model, the task model, the per tool permissions, the language servers, the providers, the skills, the agents, and the appearance.",
  );
  lines.push(
    "- The context button opens a breakdown of what fills the context window. The conversation row is not a link.",
  );
  lines.push(
    "- The change bar counts the lines a file really changed. The diff of a file opens in the editor.",
  );
  return lines.join("\n");
};
