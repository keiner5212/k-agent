import { resolveAppGenerationModel } from "@/lib/app-generation";
import { create } from "zustand";
import { Channel, invoke } from "@tauri-apps/api/core";
import i18n from "@/i18n";
import { agentRoster, systemPromptParts } from "@/lib/agent-system";
import { listAllBuiltinAgents, resolveAgentMeta } from "@/lib/builtin-agents";
import { useAgentsMdStore } from "@/lib/agents-md";
import { useAgentsStore } from "@/lib/agents";
import { useComposerStore, type ComposerMode } from "@/lib/composer";
import { expandPromptCommandsInTurns } from "@/lib/expand-composer";
import { ipcErrorMessage, isTauri } from "@/lib/platform";
import { resolveOutgoingMentions } from "@/lib/resolve-outgoing-mentions";
import { notifyResponseFinished } from "@/lib/notifications";
import { promptShapeForModel } from "@/lib/prompt-shape";
import { loadHostContext } from "@/lib/app-context";
import { composeSystemWithLanguage } from "@/lib/response-language";
import { selectRequest, useSelectionStore } from "@/lib/selected-model";
import { useSettingsStore } from "@/lib/settings";
import { rollbackCheckpoints } from "@/lib/turn-checkpoints";
import { useMcpServersStore } from "@/lib/mcp-servers";
import { useSkillsStore } from "@/lib/skills";
import {
  appendInterruptedFooter,
  buildShellResultContent,
  formatShellMessage,
  runShellCommand,
  summarizeShellResultForAi,
  type ShellChunk,
} from "@/lib/shell";
import {
  buildContextUsage,
  resolveVisionModel,
  estimateMessageCostUsd,
  estimateToolDefinitionTokens,
  loadedSkillNamesFromMessages,
  resolveSelectedModel,
} from "@/lib/context-usage";
import { estimateTokensFromText } from "@/lib/jobs-handlers";
import { useProvidersStore } from "@/lib/providers";
import { useRewindConfirmStore } from "@/lib/rewind-confirm";
import {
  applySystemReminder,
  FALLBACK_CONTEXT_WINDOW,
  sanitizeSessionsSnapshot,
  sessionMessages,
  cutIndexUnderLimit,
  mergeKeptBlocks,
  MODEL_SUMMARY_ID,
  ordinaryCallIds,
  projectModelMessages,
  splitForSummary,
  summaryTranscript,
  toChatTurns,
  trimModelContext,
} from "@/lib/session-turns";
import { getWorkerCoreSnapshot } from "@/lib/worker-cores";
import {
  parseToolChunkText,
  parseToolResultChunk,
  type AskUserAnswerEntry,
  type AskUserQuestion,
  type AskUserQuestionChunk,
  type ChatAttachment,
  type ChatChunk,
  type ChatChunkKind,
  type ChatMessage,
  type SelectedModel,
  type SendChatResult,
  type TodoDiff,
  type TodoItem,
  type ToolRoundTrace,
} from "@/types/chat";
import { useAskUserStore } from "@/lib/ask-user";
import { notifyAskUser } from "@/lib/notifications";
import {
  activateWorkspace,
  adoptUnscopedSessions,
  sessionInWorkspace,
  sortSessions,
  titleFromFirstMessage,
  workspaceKey,
  type ModelContext,
  type SessionRecord,
  type SessionsSnapshot,
} from "@/types/sessions";

export const INTERRUPT_ARM_MS = 2000;
const STREAM_PAINT_MS = 100;
const SHELL_REVEAL_DELAY_MS = 150;

export type QueuedMessage = {
  id: string;
  sessionId: string;
  text: string;
  mode: ComposerMode;
  attachments?: ChatAttachment[];
};

const previewFromMessages = (messages: ChatMessage[]): string => {
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const content = messages[i]?.content.trim();
    if (content && content.length > 0) return content;
  }
  return "";
};

const lastUserTurnId = (messages: ChatMessage[]): string | null => {
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    if (messages[i]?.role === "user") return messages[i].id;
  }
  return null;
};

const putCheckpointBack = async (
  sessionId: string,
  checkpoints: NonNullable<SessionRecord["fileCheckpoints"]>,
  side: "before" | "after",
): Promise<void> => {
  if (!isTauri() || checkpoints.length === 0) return;
  try {
    await rollbackCheckpoints(sessionId, checkpoints, side);
  } catch (error) {
    console.warn("checkpoint revert failed", error);
  }
};

const withCheckpoint = (
  session: SessionRecord,
  turnId: string | null,
  checkpointId: string | undefined,
  files: SendChatResult["files"],
): SessionRecord => {
  if (!turnId || !checkpointId || !files || files.length === 0) return session;
  return {
    ...session,
    fileCheckpoints: [...(session.fileCheckpoints ?? []), { turnId, checkpointId, files }],
  };
};

const parseTodoChunk = (raw: string): { todos: TodoItem[]; diff: TodoDiff } | null => {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") return null;
    const rawTodos = parsed.todos;
    const rawDiff = parsed.diff;
    if (!Array.isArray(rawTodos)) return null;
    const todos: TodoItem[] = [];
    for (const value of rawTodos) {
      if (!value || typeof value !== "object") return null;
      const item = value as Record<string, unknown>;
      const id = typeof item.id === "string" ? item.id.trim() : "";
      const content = typeof item.content === "string" ? item.content.trim() : "";
      const status = item.status;
      const priority = item.priority;
      if (!id || !content) return null;
      if (
        status !== "pending" &&
        status !== "in_progress" &&
        status !== "completed" &&
        status !== "cancelled"
      ) {
        return null;
      }
      if (typeof priority !== "number" || priority < 0 || priority > 10) return null;
      todos.push({ id, content, status, priority });
    }
    const diff: TodoDiff = rawDiff && typeof rawDiff === "object" ? rawDiff : {};
    return { todos, diff };
  } catch (error) {
    console.warn("todowrite chunk parse failed", error);
    return null;
  }
};

// A question that the chat cannot read would leave the tool waiting for an
// answer that can never come. The ask is cancelled so the turn continues.
const cancelUndeliveredAsk = (raw: string): void => {
  let callId = "";
  try {
    const parsed = JSON.parse(raw) as { callId?: unknown };
    if (typeof parsed.callId === "string") callId = parsed.callId.trim();
  } catch {
    return;
  }
  if (!callId) return;
  void useAskUserStore.getState().cancel(callId);
};

const handleAskUserChunk = (
  raw: string,
  messageId: string,
  sessionId: string,
): AskUserQuestionChunk | null => {
  try {
    const parsed = JSON.parse(raw) as Partial<AskUserQuestionChunk>;
    if (!parsed.callId || !Array.isArray(parsed.questions)) return null;
    const questions = parsed.questions.filter(
      (question): question is AskUserQuestion =>
        Boolean(question) &&
        typeof question.id === "string" &&
        typeof question.header === "string" &&
        typeof question.question === "string" &&
        Array.isArray(question.options),
    );
    if (questions.length === 0) return null;
    useAskUserStore.getState().upsert({
      callId: parsed.callId,
      messageId,
      sessionId,
      questions,
      answers: questions.map((question) => ({
        questionId: question.id,
        selected: [],
        freeText: "",
      })),
    });
    const first = questions[0];
    void notifyAskUser(questions.length, first ? first.question : null);
    return {
      callId: parsed.callId,
      questions,
      arguments: typeof parsed.arguments === "string" ? parsed.arguments : undefined,
      thoughtSignature:
        typeof parsed.thoughtSignature === "string" ? parsed.thoughtSignature : undefined,
    };
  } catch (error) {
    console.warn("ask_user chunk parse failed", error);
    return null;
  }
};

const restorePendingAsks = (sessions: SessionRecord[]): void => {
  for (const session of sessions) {
    for (const message of sessionMessages(session)) {
      const pending = message.pendingAsk;
      if (!pending?.callId || pending.questions.length === 0) continue;
      useAskUserStore.getState().upsert({
        callId: pending.callId,
        messageId: message.id,
        sessionId: session.id,
        questions: pending.questions,
        answers: pending.questions.map((question) => ({
          questionId: question.id,
          selected: [],
          freeText: "",
        })),
      });
    }
  }
};

export const answerSummary = (
  questions: AskUserQuestion[],
  answers: AskUserAnswerEntry[],
): string =>
  questions
    .map((question) => {
      const entry = answers.find((item) => item.questionId === question.id);
      if (!entry || entry.skipped) return `${question.header}: (skipped)`;
      const parts = [entry.selected.join(", "), entry.freeText.trim()].filter(
        (part) => part.length > 0,
      );
      return `${question.header}: ${parts.join(" | ") || "(no selection)"}`;
    })
    .join("\n");

const keepMeasuredThinking = (
  incoming: ToolRoundTrace[] | undefined,
  local: ToolRoundTrace[] | undefined,
): ToolRoundTrace[] | undefined => {
  const rows = incoming && incoming.length > 0 ? incoming : local;
  if (!rows) return undefined;
  const merged = rows.map((round, index) => {
    const kept = local?.[index]?.thinkingMs;
    if (kept === undefined) return round;
    return { ...round, thinkingMs: kept };
  });
  const extra = (local ?? [])
    .slice(rows.length)
    .map((round) => ((round.calls?.length ?? 0) === 0 ? { ...round, content: undefined } : round))
    .filter(
      (round) =>
        round.reasoning.length > 0 ||
        (round.content?.length ?? 0) > 0 ||
        (round.calls?.length ?? 0) > 0,
    );
  return extra.length > 0 ? [...merged, ...extra] : merged;
};

const thinkingDurationMs = (
  startedAt: number | undefined,
  endedAt: number | undefined,
): number | undefined => {
  if (startedAt === undefined) return undefined;
  return Math.max(0, (endedAt ?? Date.now()) - startedAt);
};

const resolveUserMessageContent = async (text: string): Promise<string> => {
  if (!text.includes("@") || !isTauri()) return text;
  const workspaceRoot = await invoke<string | null>("get_workspace_path").catch(() => null);
  if (!workspaceRoot) return text;
  return resolveOutgoingMentions(text, workspaceRoot, "plain");
};

const nextId = (): string =>
  typeof crypto !== "undefined" && "randomUUID" in crypto
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(36).slice(2)}`;

const workspacePathNow = (): string | undefined => {
  const key = workspaceKey(useSkillsStore.getState().workspacePath);
  return key.length > 0 ? key : undefined;
};

const readWorkspacePath = async (): Promise<string | undefined> => {
  if (!isTauri()) return undefined;
  try {
    const path = await invoke<string | null>("get_workspace_path");
    const key = workspaceKey(path);
    return key.length > 0 ? key : undefined;
  } catch {
    return undefined;
  }
};

const emptySession = (workspacePath?: string): SessionRecord => {
  const key = workspaceKey(workspacePath) || workspacePathNow();
  return {
    id: nextId(),
    title: "",
    preview: "",
    updatedAt: Date.now(),
    messages: [],
    ...(key ? { workspacePath: key } : {}),
  };
};

let workspaceEpoch = 0;

const snapshotFromState = (
  sessions: SessionRecord[],
  activeSessionId: string,
): SessionsSnapshot => ({
  activeSessionId,
  sessions,
});

const persistableSnapshot = (snapshot: SessionsSnapshot): SessionsSnapshot => ({
  ...snapshot,
  sessions: snapshot.sessions.map((session) => ({
    ...session,
    messages: sessionMessages(session)
      .filter(
        (message) =>
          !message.streaming || Boolean(message.pendingAsk) || Boolean(message.resumeTools),
      )
      .map((message) => {
        const { toolCalls: _toolCalls, streaming: _streaming, ...rest } = message;
        return message.pendingAsk ? { ...rest, pendingAsk: message.pendingAsk } : rest;
      }),
  })),
});

const cloneTodos = (todos: TodoItem[]): TodoItem[] => todos.map((item) => ({ ...item }));

const todosFromMessages = (messages: ChatMessage[]): TodoItem[] => {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const todos = messages[index]?.todos;
    if (todos) return cloneTodos(todos);
  }
  return [];
};

const restoreTodos = (sessions: SessionRecord[]): void => {
  // Todos are session-scoped. Restore the latest snapshot into each session
  // message so the UI can show the most recent list inline.
  for (const session of sessions) {
    const stored = session.todos;
    if (!stored || stored.length === 0) continue;
    const messages = session.messages;
    let attached = false;
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const message = messages[index];
      if (!message || message.role !== "assistant") continue;
      if (!message.todos || message.todos.length === 0) {
        message.todos = stored.map((item) => ({ ...item }));
        attached = true;
      }
      break;
    }
    if (!attached && messages.length > 0) {
      const last = messages[messages.length - 1];
      if (last) last.todos = stored.map((item) => ({ ...item }));
    }
  }
};

const HYDRATE_TIMEOUT_MS = 8000;

const invokeWithTimeout = async <T>(command: string, ms: number): Promise<T> => {
  let timer = 0;
  try {
    return await Promise.race([
      invoke<T>(command),
      new Promise<T>((_, reject) => {
        timer = window.setTimeout(() => reject(new Error("sessions hydrate timeout")), ms);
      }),
    ]);
  } finally {
    window.clearTimeout(timer);
  }
};

let persistQueue: Promise<void> = Promise.resolve();

// Every change replaces the session object, so identity is the dirty flag.
const lastPersisted = new Map<string, SessionRecord>();

// A queued message that cannot start is retried a few times, then it waits for the user.
const QUEUE_MAX_ATTEMPTS = 3;
const queueAttempts = new Map<string, number>();

const persistSnapshot = (snapshot: SessionsSnapshot): void => {
  if (!isTauri()) return;
  const changedIds: string[] = [];
  const sessions = snapshot.sessions.map((session) => {
    if (lastPersisted.get(session.id) === session) return { ...session, messages: [] };
    lastPersisted.set(session.id, session);
    changedIds.push(session.id);
    return session;
  });
  for (const id of lastPersisted.keys()) {
    if (!snapshot.sessions.some((session) => session.id === id)) lastPersisted.delete(id);
  }
  const payload = persistableSnapshot({ ...snapshot, sessions, changedIds });
  // Overlapping saves must finish in call order. A slower older save used to land last.
  persistQueue = persistQueue.then(async () => {
    try {
      await invoke("save_sessions", { snapshot: payload });
    } catch (error) {
      // A lost save must not mark the sessions as written.
      lastPersisted.clear();
      console.warn("sessions persist failed", error);
    }
  });
};

const resolveTitleModel = (): SelectedModel | null => {
  const { titleGenerationModel } = useSettingsStore.getState();
  if (titleGenerationModel) return titleGenerationModel;
  return useSelectionStore.getState().selection;
};

const resolveSendRequest = () => {
  const request = selectRequest(useSelectionStore.getState());
  return {
    reasoningMode: request.reasoningMode ?? null,
    effort: request.effort ?? null,
    serviceTier: request.serviceTier ?? null,
    temperature: request.temperature ?? null,
    extra: Object.entries(request.extra ?? {}).map(([name, value]) => ({ name, value })),
    limitProviderDataUse: useSettingsStore.getState().limitProviderDataUse,
  };
};

type CompactOutcome = "compacted" | "skipped" | "failed";

export type ActionCommandId = "undo" | "redo" | "stop" | "compact" | "help";

export type PendingCommand = {
  sessionId: string;
  commandId: ActionCommandId;
};

const beginCommand = (sessionId: string, commandId: ActionCommandId): void => {
  useSessionsStore.setState({ pendingCommand: { sessionId, commandId } });
};

const endCommand = (): void => {
  if (useSessionsStore.getState().pendingCommand) {
    useSessionsStore.setState({ pendingCommand: null });
  }
};

const sameIds = (left: readonly string[], right: readonly string[]): boolean =>
  left.length === right.length && left.every((id, index) => id === right[index]);

const storeModelContext = (
  sessionId: string,
  previous: ChatMessage[],
  context: ModelContext,
  spentDelta = 0,
): { messages: ChatMessage[]; outcome: CompactOutcome } => {
  const stamp = previous.map((message) => message.id).join("\n");
  const state = useSessionsStore.getState();
  const session = state.sessions.find((item) => item.id === sessionId);
  const current = sessionMessages(session);
  if (current.map((message) => message.id).join("\n") !== stamp) {
    return {
      messages: projectModelMessages(previous, session?.modelContext),
      outcome: "failed",
    };
  }
  const nextSessions = patchActiveSession(state.sessions, sessionId, (item) => {
    const spentUsd = (item.spentUsd ?? 0) + (spentDelta > 0 ? spentDelta : 0);
    return {
      ...item,
      modelContext: context,
      updatedAt: Date.now(),
      ...(spentUsd > 0 ? { spentUsd } : {}),
    };
  });
  useSessionsStore.setState({ sessions: nextSessions });
  void persistSnapshot(snapshotFromState(nextSessions, state.activeSessionId ?? sessionId));
  return { messages: projectModelMessages(current, context), outcome: "compacted" };
};

const compactHistory = async (
  sessionId: string,
  messages: ChatMessage[],
  system: string,
  toolNames: readonly string[],
  selection: SelectedModel,
  force = false,
): Promise<{ messages: ChatMessage[]; outcome: CompactOutcome }> => {
  const storedContext = useSessionsStore
    .getState()
    .sessions.find((session) => session.id === sessionId)?.modelContext;
  const view = projectModelMessages(messages, storedContext);
  const { contextSummarizePercent, limitProviderDataUse } = useSettingsStore.getState();
  const summarizer = resolveAppGenerationModel() ?? selection;
  if (!force && contextSummarizePercent <= 0) return { messages: view, outcome: "skipped" };
  const providers = useProvidersStore.getState().providers;
  const model = resolveSelectedModel(providers, selection);
  const catalogWindow = model?.contextWindow;
  const windowTokens = catalogWindow && catalogWindow > 0 ? catalogWindow : FALLBACK_CONTEXT_WINDOW;
  const usageOf = (items: readonly ChatMessage[]) =>
    buildContextUsage({
      windowTokens,
      messages: [...items],
      cost: undefined,
      vision: resolveVisionModel(providers, selection),
      extras: {
        systemPrompt: estimateTokensFromText(system),
        toolDefinitions: estimateToolDefinitionTokens(toolNames),
      },
    });
  const usage = usageOf(view);
  const pricedModel = resolveSelectedModel(providers, selection);
  const pricedVision = resolveVisionModel(providers, selection);
  const priceOf = (items: readonly ChatMessage[]): number =>
    estimateMessageCostUsd([...items], pricedModel?.cost, 0, pricedVision);
  const spentFor = (context: ModelContext): number =>
    Math.max(0, priceOf(view) - priceOf(projectModelMessages(messages, context)));
  if (!force && usage.percent < contextSummarizePercent)
    return { messages: view, outcome: "skipped" };
  const tailBudget = force
    ? 8_000
    : Math.max(4_000, Math.floor((windowTokens * (100 - contextSummarizePercent)) / 100));
  let split = splitForSummary(view, tailBudget);
  const tailForCheck = split.tail.length > 0 ? split.tail : view.slice(-1);
  if (view.length > 1 && usageOf(tailForCheck).percent >= contextSummarizePercent) {
    const start = cutIndexUnderLimit(
      view,
      (items) => usageOf(items).percent < contextSummarizePercent,
    );
    if (start > 0) split = { head: view.slice(0, start), tail: view.slice(start) };
  }
  const { head, tail } = split;
  const storedById = new Map(messages.map((message) => [message.id, message]));
  const realOf = (items: ChatMessage[]): ChatMessage[] =>
    items
      .filter((message) => message.id !== MODEL_SUMMARY_ID)
      .map((message) => storedById.get(message.id) ?? message);
  const omittedOf = (items: ChatMessage[]): string[] => realOf(items).flatMap(ordinaryCallIds);
  const realHead = realOf(head);
  const foldSummary =
    realHead.length === 0 &&
    usage.percent >= contextSummarizePercent &&
    head.some((message) => message.id === MODEL_SUMMARY_ID);
  if (realHead.length === 0 && !foldSummary) {
    const omittedCallIds = omittedOf(view);
    const previous = storedContext?.omittedCallIds ?? [];
    if (sameIds(omittedCallIds, previous)) return { messages: view, outcome: "skipped" };
    const keptContext = {
      summary: storedContext?.summary ?? "",
      throughId: storedContext?.throughId ?? "",
      omittedCallIds,
    };
    return storeModelContext(sessionId, messages, keptContext, spentFor(keptContext));
  }
  const transcript = summaryTranscript(head);
  if (transcript.length === 0) return { messages: view, outcome: "skipped" };
  try {
    const result = await invoke<{ summary: string }>("summarize_conversation", {
      input: {
        providerId: summarizer.providerId,
        modelId: summarizer.modelId,
        transcript,
        sessionId,
        limitProviderDataUse,
      },
    });
    const summary = result.summary.trim();
    if (summary.length === 0) return { messages: view, outcome: "failed" };
    const kept = mergeKeptBlocks(storedContext?.summary ?? "", realHead);
    const summaryBody = kept
      ? `<conversation-summary>\n${summary}\n</conversation-summary>\n\n${kept}`
      : `<conversation-summary>\n${summary}\n</conversation-summary>`;
    const throughId = realHead[realHead.length - 1]?.id ?? storedContext?.throughId ?? "";
    const nextContext = {
      summary: summaryBody,
      throughId,
      omittedCallIds: omittedOf(tail),
    };
    return storeModelContext(sessionId, messages, nextContext, spentFor(nextContext));
  } catch (error) {
    console.warn("context summarize failed", error);
    return { messages: view, outcome: "failed" };
  }
};

const generateSessionTitle = async (sessionId: string, firstMessage: string): Promise<string> => {
  const { titleUseFirstMessage } = useSettingsStore.getState();
  if (titleUseFirstMessage) return titleFromFirstMessage(firstMessage);

  const model = resolveTitleModel();
  if (!model || !isTauri()) return titleFromFirstMessage(firstMessage);

  try {
    const result = await invoke<{ title: string }>("generate_session_title", {
      input: {
        providerId: model.providerId,
        modelId: model.modelId,
        message: firstMessage,
        sessionId,
        limitProviderDataUse: useSettingsStore.getState().limitProviderDataUse,
      },
    });
    const title = result.title.trim();
    return title.length > 0 ? title : titleFromFirstMessage(firstMessage);
  } catch (error) {
    console.warn("session title generation failed", error);
    return titleFromFirstMessage(firstMessage);
  }
};

const patchActiveSession = (
  sessions: SessionRecord[],
  activeSessionId: string,
  patch: (session: SessionRecord) => SessionRecord,
): SessionRecord[] =>
  sessions.map((session) => (session.id === activeSessionId ? patch(session) : session));

const isBlankSession = (session: SessionRecord): boolean =>
  sessionMessages(session).length === 0 && session.title.trim().length === 0;

const ensureSession = (
  sessions: SessionRecord[],
  activeSessionId: string | null,
): { sessions: SessionRecord[]; activeSessionId: string } => {
  const current = activeSessionId
    ? sessions.find((session) => session.id === activeSessionId)
    : undefined;
  if (current) return { sessions, activeSessionId: current.id };
  const session = emptySession();
  return { sessions: sortSessions([session, ...sessions]), activeSessionId: session.id };
};

export type ConfirmChoice = "deny" | "once" | "session" | "answer";

type ReplayAsk = {
  assistantId: string;
  resumeConfirmed: boolean;
};

const withoutAskFlags = (message: ChatMessage): ChatMessage => {
  const { pendingAsk: _pending, resumeTools: _resume, ...rest } = message;
  return rest;
};

export const confirmChoiceFrom = (
  questions: AskUserQuestion[],
  answers: AskUserAnswerEntry[],
): ConfirmChoice => {
  const confirm = questions.find((question) => question.id === "outside_confirm");
  if (!confirm) return "answer";
  const entry = answers.find((item) => item.questionId === confirm.id);
  if (!entry || entry.skipped) return "deny";
  if (entry.selected.includes("Accept for this chat")) return "session";
  if (entry.selected.includes("Accept this time")) return "once";
  return "deny";
};

const sendEpochs = new Map<string, number>();

const nextSendEpoch = (sessionId: string): number => {
  const epoch = (sendEpochs.get(sessionId) ?? 0) + 1;
  sendEpochs.set(sessionId, epoch);
  return epoch;
};

const sendEpochOf = (sessionId: string): number => sendEpochs.get(sessionId) ?? 0;

/** A chat that is busy does not stop another chat. */
const isSessionBusy = (
  state: { sendingSessionIds: string[]; shellRunningSessionIds: string[] },
  sessionId: string | null,
): boolean => {
  if (!sessionId) return false;
  return (
    state.sendingSessionIds.includes(sessionId) || state.shellRunningSessionIds.includes(sessionId)
  );
};

const continueResumedTools = (sessions: SessionRecord[]): void => {
  if (!isTauri()) return;
  for (const session of sessions) {
    for (const message of sessionMessages(session)) {
      if (!message.resumeTools || message.pendingAsk) continue;
      const calls = (message.toolRounds ?? []).flatMap((round) => round.calls ?? []);
      const missingOutput = calls.some((call) => call.output === undefined);
      const hasReply = message.content.trim().length > 0 && !missingOutput;
      if (hasReply || calls.length === 0) continue;
      const sessionId = session.id;
      const assistantId = message.id;
      void (async () => {
        try {
          await invoke("cancel_running_task", { sessionId });
        } catch (error) {
          console.warn("cancel_running_task failed", error);
        }
        await useSessionsStore.getState().send("", sessionId, undefined, {
          assistantId,
          resumeConfirmed: missingOutput,
        });
      })();
    }
  }
};

type SessionsStore = {
  sessions: SessionRecord[];
  activeSessionId: string | null;
  sendingSessionIds: string[];
  shellRunningSessionIds: string[];
  allowAllSessionIds: string[];
  hydrated: boolean;
  sending: boolean;
  shellRunning: boolean;
  interruptArmedAt: number | null;
  queued: QueuedMessage[];
  error?: string;
  canRetry: boolean;
  pendingCommand: PendingCommand | null;
  actionChoice: PendingCommand | null;
  queuedAction: PendingCommand | null;
  offerAction: (commandId: ActionCommandId) => void;
  resolveActionChoice: (interrupt: boolean) => void;
  drainQueuedAction: (sessionId: string) => Promise<void>;
  hydrate: () => Promise<void>;
  focusWorkspace: () => Promise<void>;
  forgetBlankSessions: () => void;
  create: () => void;
  select: (id: string) => void;
  remove: (id: string) => Promise<void>;
  send: (
    text: string,
    sessionId?: string,
    attachments?: ChatAttachment[],
    replay?: ReplayAsk,
  ) => Promise<boolean>;
  allowOutsideWorkspace: (sessionId: string) => void;
  setAllowAll: (sessionId: string, enabled: boolean) => Promise<void>;
  refreshAllowAll: (sessionId: string) => Promise<void>;
  clearPendingAsk: (callId: string) => void;
  resumeAsk: (callId: string, text: string, choice: ConfirmChoice) => Promise<boolean>;
  runShell: (text: string, sessionId?: string) => Promise<boolean>;
  enqueue: (text: string, mode: ComposerMode, attachments?: ChatAttachment[]) => void;
  removeQueued: (id: string) => void;
  flushQueued: () => void;
  sendQueuedNow: (id?: string) => Promise<void>;
  interruptActiveTask: () => Promise<boolean>;
  armInterrupt: () => void;
  disarmInterrupt: () => void;
  rewindTo: (messageId: string) => Promise<boolean>;
  redo: () => Promise<boolean>;
  retryFrom: (messageId: string) => Promise<boolean>;
  rewindLastUserMessage: () => void;
  editQueued: (id: string) => void;
  retryLast: () => void;
  compactActive: () => Promise<void>;
};

const syncAllowAll = async (
  set: (updater: (state: SessionsStore) => Partial<SessionsStore>) => void,
  sessionId: string,
  enabled: boolean | null,
): Promise<void> => {
  if (!sessionId) return;
  try {
    const allowed = await invoke<boolean>("set_chat_allow_all", { sessionId, enabled });
    set((state) => ({
      allowAllSessionIds: allowed
        ? state.allowAllSessionIds.includes(sessionId)
          ? state.allowAllSessionIds
          : [...state.allowAllSessionIds, sessionId]
        : state.allowAllSessionIds.filter((id) => id !== sessionId),
    }));
  } catch (error) {
    console.warn("set_chat_allow_all failed", error);
  }
};

export const useSessionsStore = create<SessionsStore>((set, get) => ({
  sessions: [],
  activeSessionId: null,
  sendingSessionIds: [],
  shellRunningSessionIds: [],
  allowAllSessionIds: [],
  hydrated: false,
  sending: false,
  shellRunning: false,
  interruptArmedAt: null,
  queued: [],
  canRetry: false,
  pendingCommand: null,
  actionChoice: null,
  queuedAction: null,

  hydrate: async () => {
    if (get().hydrated) return;
    if (!isTauri()) {
      const session = emptySession();
      set({
        sessions: [session],
        activeSessionId: session.id,
        hydrated: true,
      });
      return;
    }
    const epoch = workspaceEpoch;
    try {
      const snapshot = sanitizeSessionsSnapshot(
        await invokeWithTimeout<SessionsSnapshot>("load_sessions", HYDRATE_TIMEOUT_MS),
      );
      if (get().hydrated) return;
      const path = await readWorkspacePath();
      if (get().hydrated) return;
      const adopted = adoptUnscopedSessions(snapshot.sessions, path);
      const focused = activateWorkspace(adopted.sessions, snapshot.activeSessionId, path, nextId);
      set({
        sessions: focused.sessions,
        activeSessionId: focused.activeSessionId,
        hydrated: true,
      });
      if (adopted.changed || focused.changed) {
        void persistSnapshot(snapshotFromState(focused.sessions, focused.activeSessionId));
      }
      restorePendingAsks(focused.sessions);
      restoreTodos(focused.sessions);
      continueResumedTools(focused.sessions);
      if (epoch !== workspaceEpoch) await get().focusWorkspace();
    } catch (error) {
      console.warn("sessions hydrate failed", error);
      if (get().hydrated) return;
      const session = emptySession();
      set({
        sessions: [session],
        activeSessionId: session.id,
        hydrated: true,
      });
    }
  },

  focusWorkspace: async () => {
    const epoch = (workspaceEpoch += 1);
    if (!get().hydrated) return;
    const path = await readWorkspacePath();
    if (epoch !== workspaceEpoch || !get().hydrated) return;
    const focused = activateWorkspace(get().sessions, get().activeSessionId, path, nextId);
    if (!focused.changed) return;
    set({
      sessions: focused.sessions,
      activeSessionId: focused.activeSessionId,
      error: undefined,
    });
    void persistSnapshot(snapshotFromState(focused.sessions, focused.activeSessionId));
  },

  forgetBlankSessions: () => {
    const { sessions, activeSessionId } = get();
    const next = sessions.filter(
      (session) => session.id === activeSessionId || !isBlankSession(session),
    );
    if (next.length === 0 || next.length === sessions.length) return;
    const keptId = next.some((session) => session.id === activeSessionId)
      ? activeSessionId
      : (next[0]?.id ?? null);
    set({ sessions: next, activeSessionId: keptId });
    if (!get().sending && !get().shellRunning && keptId) {
      void persistSnapshot(snapshotFromState(next, keptId));
    }
  },

  create: () => {
    const { sessions, activeSessionId } = get();
    const current = activeSessionId
      ? sessions.find((session) => session.id === activeSessionId)
      : undefined;
    if (current && isBlankSession(current) && sessionInWorkspace(current, workspacePathNow())) {
      set({ activeSessionId: current.id, error: undefined });
      return;
    }
    const session = emptySession();
    const next = sortSessions([session, ...sessions]);
    set({ sessions: next, activeSessionId: session.id, error: undefined });
    void persistSnapshot(snapshotFromState(next, session.id));
  },

  select: (id) => {
    if (!get().sessions.some((session) => session.id === id)) return;
    set({ activeSessionId: id, error: undefined });
    void persistSnapshot(snapshotFromState(get().sessions, id));
  },

  remove: async (id) => {
    const { sessions, activeSessionId, sendingSessionIds, shellRunningSessionIds } = get();
    const nextSessions = sessions.filter(
      (session) => session.id !== id && session.parentSessionId !== id,
    );
    const stopSending = sendingSessionIds.includes(id);
    const stopShell = shellRunningSessionIds.includes(id);
    const leftSending = sendingSessionIds.filter((item) => item !== id);
    const leftShell = shellRunningSessionIds.filter((item) => item !== id);
    if (stopSending || stopShell) {
      try {
        await invoke<boolean>("cancel_running_task", { sessionId: id });
      } catch (error) {
        console.warn("cancel_running_task failed", error);
      }
    }
    const here = nextSessions.filter(
      (session) => !session.parentSessionId && sessionInWorkspace(session, workspacePathNow()),
    );
    if (here.length === 0) {
      const session = emptySession();
      const seeded = sortSessions([session, ...nextSessions]);
      set({
        sessions: seeded,
        activeSessionId: session.id,
        error: undefined,
        queued: get().queued.filter((item) => item.sessionId !== id),
        ...(stopSending ? { sending: leftSending.length > 0, sendingSessionIds: leftSending } : {}),
        ...(stopShell
          ? { shellRunning: leftShell.length > 0, shellRunningSessionIds: leftShell }
          : {}),
      });
      void persistSnapshot(snapshotFromState(seeded, session.id));
      if (stopSending || stopShell) get().flushQueued();
      return;
    }
    const sorted = sortSessions(nextSessions);
    const sortedHere = sortSessions(here);
    const fallbackId = sortedHere[0]?.id;
    if (!fallbackId) return;
    const nextActiveId =
      activeSessionId !== null &&
      activeSessionId !== id &&
      sortedHere.some((session) => session.id === activeSessionId)
        ? activeSessionId
        : fallbackId;
    set({
      sessions: sorted,
      activeSessionId: nextActiveId,
      error: undefined,
      queued: get().queued.filter((item) => item.sessionId !== id),
      ...(stopSending ? { sending: leftSending.length > 0, sendingSessionIds: leftSending } : {}),
      ...(stopShell
        ? { shellRunning: leftShell.length > 0, shellRunningSessionIds: leftShell }
        : {}),
    });
    void persistSnapshot(snapshotFromState(sorted, nextActiveId));
    if (stopSending || stopShell) get().flushQueued();
  },

  allowOutsideWorkspace: (sessionId) => {
    const nextSessions = get().sessions.map((session) =>
      session.id === sessionId ? { ...session, outsideWorkspaceAllowed: true } : session,
    );
    set({ sessions: nextSessions });
    void persistSnapshot(snapshotFromState(nextSessions, get().activeSessionId ?? sessionId));
  },

  setAllowAll: (sessionId, enabled) => syncAllowAll(set, sessionId, enabled),

  refreshAllowAll: (sessionId) => syncAllowAll(set, sessionId, null),

  clearPendingAsk: (callId) => {
    let sessionId: string | null = null;
    const nextSessions = get().sessions.map((session) => {
      const messages = session.messages.map((message) => {
        if (message.pendingAsk?.callId !== callId) return message;
        sessionId = session.id;
        const { pendingAsk: _pending, ...rest } = message;
        return { ...rest, resumeTools: true };
      });
      if (messages.every((message, index) => message === session.messages[index])) return session;
      return { ...session, messages };
    });
    if (!sessionId) return;
    set({ sessions: nextSessions });
    void persistSnapshot(snapshotFromState(nextSessions, get().activeSessionId ?? sessionId));
  },

  resumeAsk: async (callId, text, choice) => {
    let sessionId: string | null = null;
    let assistantId: string | null = null;
    const denyText = "User denied access outside the workspace.";
    const nextSessions = get().sessions.map((session) => {
      const messages = session.messages.map((message) => {
        if (message.pendingAsk?.callId !== callId) return message;
        sessionId = session.id;
        assistantId = message.id;
        const toolRounds = (message.toolRounds ?? []).map((round) => ({
          ...round,
          calls: round.calls.map((call) => {
            if (choice === "answer" && call.id === callId) return { ...call, output: text };
            if (choice === "deny" && call.output === undefined) {
              return { ...call, output: denyText };
            }
            return call;
          }),
        }));
        return { ...withoutAskFlags(message), toolRounds, streaming: false };
      });
      if (messages.every((message, index) => message === session.messages[index])) return session;
      return { ...session, messages };
    });
    if (!sessionId || !assistantId) return false;
    set({ sessions: nextSessions });
    void persistSnapshot(snapshotFromState(nextSessions, get().activeSessionId ?? sessionId));
    return get().send("", sessionId, undefined, {
      assistantId,
      resumeConfirmed: choice === "once" || choice === "session",
    });
  },

  send: async (text, targetSessionId, attachments, replay) => {
    const trimmed = replay ? "" : text.trim();
    const pending = attachments ?? [];
    if (!replay && !trimmed && pending.length === 0) return false;
    if (!get().hydrated) return false;

    const selection = useSelectionStore.getState().selection;
    if (!selection || !isTauri()) return false;

    let sessions = get().sessions;
    let sessionId = targetSessionId ?? get().activeSessionId;
    if (targetSessionId) {
      if (!sessions.some((session) => session.id === targetSessionId)) return false;
    } else {
      const ensured = ensureSession(sessions, sessionId);
      if (ensured.activeSessionId !== get().activeSessionId) {
        set({ sessions: ensured.sessions, activeSessionId: ensured.activeSessionId });
        void persistSnapshot(snapshotFromState(ensured.sessions, ensured.activeSessionId));
      }
      sessions = ensured.sessions;
      sessionId = ensured.activeSessionId;
    }
    if (!sessionId) return false;
    // The chat that is sending is the only one that cannot send.
    if (isSessionBusy(get(), sessionId)) return false;
    const activeSession = sessions.find((session) => session.id === sessionId);
    if (!activeSession) return false;

    const stickActive = get().activeSessionId === sessionId || get().activeSessionId === null;
    const epoch = nextSendEpoch(sessionId);
    const turnStartedAt = Date.now();
    set({
      sending: true,
      sendingSessionIds: [...get().sendingSessionIds, sessionId],
      error: undefined,
      canRetry: false,
      ...(stickActive ? { activeSessionId: sessionId } : {}),
    });

    const isFirstMessage = !replay && sessionMessages(activeSession).length === 0;
    const request = resolveSendRequest();
    let content = "";
    if (!replay) {
      try {
        content = await resolveUserMessageContent(trimmed);
      } catch (error) {
        const left = get().sendingSessionIds.filter((id) => id !== sessionId);
        set({
          sending: left.length > 0,
          sendingSessionIds: left,
          error: ipcErrorMessage(error),
          canRetry: false,
        });
        get().flushQueued();
        return true;
      }
    }
    if (!get().sendingSessionIds.includes(sessionId)) return true;
    const latest = get().sessions.find((session) => session.id === sessionId);
    if (!latest) {
      const left = get().sendingSessionIds.filter((id) => id !== sessionId);
      set({ sending: left.length > 0, sendingSessionIds: left });
      get().flushQueued();
      return true;
    }
    const now = Date.now();
    const userMessageId = nextId();
    const turnId = replay ? lastUserTurnId(sessionMessages(latest)) : userMessageId;
    const withUser = replay
      ? get().sessions
      : sortSessions(
          patchActiveSession(get().sessions, sessionId, (session) => ({
            ...session,
            redo: undefined,
            preview: content.trim() || pending[0]?.name || content,
            updatedAt: now,
            messages: [
              ...sessionMessages(session),
              {
                id: userMessageId,
                role: "user" as const,
                content,
                ...(pending.length > 0 ? { attachments: pending } : {}),
              },
            ],
          })),
        );
    if (!replay) {
      set({
        sessions: withUser,
        ...(stickActive ? { activeSessionId: sessionId } : {}),
      });
      void persistSnapshot(snapshotFromState(withUser, get().activeSessionId ?? sessionId));
    }

    const applyTitle = (title: string): void => {
      const nextSessions = sortSessions(
        patchActiveSession(get().sessions, sessionId, (session) => ({
          ...session,
          title,
        })),
      );
      set({ sessions: nextSessions });
      const active = get().activeSessionId ?? sessionId;
      void persistSnapshot(snapshotFromState(nextSessions, active));
    };

    if (isFirstMessage && !activeSession.title) {
      if (trimmed) {
        void generateSessionTitle(sessionId, trimmed).then(applyTitle);
      } else if (pending[0]?.name) {
        applyTitle(pending[0].name);
      }
    }

    let paintTimer = 0;
    const cancelPaint = (): void => {
      if (!paintTimer) return;
      window.clearTimeout(paintTimer);
      paintTimer = 0;
    };

    try {
      const assistantId = replay?.assistantId ?? nextId();
      let thinkingStartedAt: number | undefined;
      let thinkingEndedAt: number | undefined;
      const rounds: ToolRoundTrace[] = [];
      let activeRoundIndex = 0;
      // Boundary: any non-tool chunk after a tool starts a new round so
      // reasoning/tool/reasoning/tool chains render as separate collapsibles.
      let lastChunkKind: ChatChunkKind | null = null;
      let roundStartedAt: number | undefined;
      const contentParts: string[] = [];
      const reasoningParts: string[] = [];
      let lastPaintAt = 0;
      const commitBuffer = (): void => {
        const round = rounds[activeRoundIndex];
        if (!round) return;
        if (contentParts.length > 0) {
          round.content = `${round.content ?? ""}${contentParts.join("")}`;
          contentParts.length = 0;
        }
        if (reasoningParts.length > 0) {
          round.reasoning = `${round.reasoning}${reasoningParts.join("")}`;
          reasoningParts.length = 0;
        }
      };
      const publishStreaming = (preview: string | null): void => {
        if (!get().sendingSessionIds.includes(sessionId)) return;
        const nextSessions = get().sessions.map((session) => {
          if (session.id !== sessionId) return session;
          const index = session.messages.findIndex((message) => message.id === assistantId);
          if (index < 0) {
            return {
              ...session,
              preview: preview ?? session.preview,
              messages: [
                ...session.messages,
                {
                  id: assistantId,
                  role: "assistant" as const,
                  content: preview ?? "",
                  toolRounds: snapshotRounds(),
                  streaming: true,
                },
              ],
            };
          }
          const messages = session.messages.slice();
          const current = messages[index];
          if (!current) return session;
          messages[index] = {
            ...current,
            content: preview ?? current.content,
            toolRounds: snapshotRounds(),
            streaming: true,
          };
          return {
            ...session,
            preview: preview ?? session.preview,
            messages,
          };
        });
        set({ sessions: nextSessions });
      };
      const paintStreaming = (): void => {
        paintTimer = 0;
        commitBuffer();
        lastPaintAt = performance.now();
        publishStreaming(rounds[activeRoundIndex]?.content ?? null);
      };
      const schedulePaint = (): void => {
        const now = performance.now();
        const sincePaint = lastPaintAt === 0 ? STREAM_PAINT_MS : now - lastPaintAt;
        if (sincePaint >= STREAM_PAINT_MS) {
          cancelPaint();
          paintStreaming();
          return;
        }
        if (paintTimer) return;
        paintTimer = window.setTimeout(paintStreaming, STREAM_PAINT_MS - sincePaint);
      };
      const ensureActiveRound = (): ToolRoundTrace => {
        while (rounds.length <= activeRoundIndex) {
          rounds.push({ reasoning: "", calls: [] });
        }
        return rounds[activeRoundIndex];
      };
      const recordRoundThinkingMs = (round: ToolRoundTrace, endedAt: number): void => {
        if (round.thinkingMs === undefined && roundStartedAt !== undefined) {
          round.thinkingMs = Math.max(0, endedAt - roundStartedAt);
        }
      };
      const snapshotRounds = (): ToolRoundTrace[] =>
        rounds.map((round) => {
          const snap: ToolRoundTrace = {
            reasoning: round.reasoning,
            calls: [...round.calls],
          };
          if (round.content !== undefined) snap.content = round.content;
          if (round.thinkingMs !== undefined) snap.thinkingMs = round.thinkingMs;
          return snap;
        });
      const onChunk = new Channel<ChatChunk>();
      onChunk.onmessage = (chunk) => {
        if (!chunk.text || !get().sendingSessionIds.includes(sessionId)) return;
        if (chunk.kind === "tool_result") {
          const update = parseToolResultChunk(chunk.text);
          if (update) {
            let matched = false;
            for (const round of rounds) {
              const index = round.calls.findIndex((call) => call.id && call.id === update.id);
              if (index < 0) continue;
              const current = round.calls[index];
              if (!current) continue;
              const calls = round.calls.slice();
              calls[index] = {
                ...current,
                output: update.output ?? current.output,
                display: update.display ?? current.display,
              };
              round.calls = calls;
              matched = true;
              break;
            }
            if (!matched) {
              const round = ensureActiveRound();
              round.calls = [...round.calls, update];
            }
          }
          cancelPaint();
          commitBuffer();
          publishStreaming(rounds[activeRoundIndex]?.content ?? null);
          return;
        }
        const isReasoning = chunk.kind === "reasoning";
        const isTool = chunk.kind === "tool";
        if (isReasoning || isTool) {
          thinkingStartedAt ??= Date.now();
        } else if (thinkingStartedAt !== undefined && thinkingEndedAt === undefined) {
          thinkingEndedAt = Date.now();
        }
        if (chunk.kind === "question") {
          cancelPaint();
          commitBuffer();
          const pending = handleAskUserChunk(chunk.text, assistantId, sessionId);
          if (!pending) {
            cancelUndeliveredAsk(chunk.text);
          }
          if (pending) {
            const activeRound = ensureActiveRound();
            const calls = activeRound.calls.map((call) => ({ ...call }));
            let index = -1;
            for (let cursor = calls.length - 1; cursor >= 0; cursor -= 1) {
              if (calls[cursor]?.name === "ask_user") {
                index = cursor;
                break;
              }
            }
            const current = index >= 0 ? calls[index] : undefined;
            if (current && index >= 0) {
              calls[index] = {
                ...current,
                id: pending.callId,
                arguments: pending.arguments || current.arguments,
                thoughtSignature: pending.thoughtSignature || current.thoughtSignature,
              };
              activeRound.calls = calls;
            }
          }
          const nextSessions = get().sessions.map((session) => {
            if (session.id !== sessionId) return session;
            const index = session.messages.findIndex((message) => message.id === assistantId);
            const pendingAsk = pending
              ? { callId: pending.callId, questions: pending.questions }
              : undefined;
            if (index < 0) {
              return {
                ...session,
                messages: [
                  ...session.messages,
                  {
                    id: assistantId,
                    role: "assistant" as const,
                    content: "",
                    toolRounds: snapshotRounds(),
                    streaming: true,
                    ...(pendingAsk ? { pendingAsk } : {}),
                  },
                ],
              };
            }
            const messages = session.messages.slice();
            const current = messages[index];
            if (!current) return session;
            messages[index] = {
              ...current,
              toolRounds: snapshotRounds(),
              streaming: true,
              ...(pendingAsk ? { pendingAsk } : {}),
            };
            return { ...session, messages };
          });
          set({ sessions: nextSessions });
          void persistSnapshot(snapshotFromState(nextSessions, get().activeSessionId ?? sessionId));
          return;
        }
        if (chunk.kind === "todo") {
          cancelPaint();
          commitBuffer();
          const parsed = parseTodoChunk(chunk.text);
          if (parsed) {
            const { todos } = parsed;
            const nextSessions = get().sessions.map((session) => {
              if (session.id !== sessionId) return session;
              const index = session.messages.findIndex((message) => message.id === assistantId);
              if (index < 0) return { ...session, todos };
              const messages = session.messages.slice();
              const current = messages[index];
              if (!current) return session;
              messages[index] = { ...current, todos };
              return { ...session, messages, todos };
            });
            set({ sessions: nextSessions });
            void persistSnapshot(
              snapshotFromState(nextSessions, get().activeSessionId ?? sessionId),
            );
            return;
          }
        }
        if (lastChunkKind === "tool" && !isTool) {
          commitBuffer();
          activeRoundIndex += 1;
          roundStartedAt = undefined;
        }
        const activeRound = ensureActiveRound();
        if (isReasoning) {
          if (roundStartedAt === undefined) roundStartedAt = Date.now();
          reasoningParts.push(chunk.text);
        } else if (isTool) {
          recordRoundThinkingMs(activeRound, Date.now());
          roundStartedAt = undefined;
          const toolCall = parseToolChunkText(chunk.text);
          if (toolCall) activeRound.calls = [...activeRound.calls, toolCall];
        } else if (chunk.kind === "content") {
          recordRoundThinkingMs(activeRound, Date.now());
          contentParts.push(chunk.text);
        }
        lastChunkKind = chunk.kind;
        if (!isTool) {
          schedulePaint();
          return;
        }
        cancelPaint();
        commitBuffer();
        publishStreaming(activeRound.content ?? null);
      };

      const { forceResponseLanguage, responseLanguage, reminderInterval, workspaceMemoryEnabled } =
        useSettingsStore.getState();
      const selectedAgent = useComposerStore.getState().selectedAgent;
      const agentContexts = useAgentsStore.getState().contexts;
      const skillContexts = useSkillsStore.getState().contexts;
      const t = i18n.t.bind(i18n);
      const agent = resolveAgentMeta(selectedAgent, agentContexts, t);
      let historyMessages = sessionMessages(withUser.find((session) => session.id === sessionId));
      const loadedSkills = loadedSkillNamesFromMessages(historyMessages);
      const shape = promptShapeForModel(selection.modelId);
      const readBeforeEdit = useSettingsStore.getState().readBeforeEdit;
      let notes = "";
      if (workspaceMemoryEnabled && isTauri()) {
        try {
          notes = await invoke<string>("read_workspace_notes");
        } catch (error) {
          console.warn("read_workspace_notes failed", error);
        }
      }
      const parts = systemPromptParts({
        agent,
        skillContexts,
        loadedSkills,
        roster: agentRoster(agentContexts, agent?.name ?? ""),
        mcpServers: useMcpServersStore.getState().servers,
        workspaceMemoryEnabled,
        notes,
        agentsMdFiles: useAgentsMdStore.getState().files,
        hostBody: await loadHostContext(),
        shape,
        readBeforeEdit,
      });
      const system = composeSystemWithLanguage(
        parts.base,
        forceResponseLanguage,
        responseLanguage,
        parts.rules,
        shape,
        parts.environment,
      );
      const toolNames = agent?.tools ?? [];
      if (!replay) {
        historyMessages = (
          await compactHistory(sessionId, historyMessages, system, toolNames, selection)
        ).messages;
      } else {
        const context = get().sessions.find((session) => session.id === sessionId)?.modelContext;
        historyMessages = projectModelMessages(historyMessages, context);
      }
      const chatTurns = applySystemReminder(
        expandPromptCommandsInTurns(toChatTurns(historyMessages)),
        system,
        reminderInterval,
      );
      const result = await invoke<SendChatResult>("send_chat_message", {
        input: {
          providerId: selection.providerId,
          modelId: selection.modelId,
          messages: chatTurns,
          system: system.length > 0 ? system : null,
          request,
          sessionId: sessionId,
          outsideWorkspaceAllowed: Boolean(
            get().sessions.find((session) => session.id === sessionId)?.outsideWorkspaceAllowed,
          ),
          resumeConfirmed: Boolean(replay?.resumeConfirmed),
          toolNames,
          workerCores: getWorkerCoreSnapshot().limit,
          allowedCommands: useSettingsStore.getState().allowedCommands,
          blockedCommands: useSettingsStore.getState().blockedCommands,
          shellProgram: useSettingsStore.getState().shellProgram,
          contextSummarizePercent: useSettingsStore.getState().contextSummarizePercent,
          summaryProviderId: resolveAppGenerationModel()?.providerId ?? null,
          summaryModelId: resolveAppGenerationModel()?.modelId ?? null,
          agentPersonalities: Object.fromEntries(
            listAllBuiltinAgents(t).map((agent) => [agent.name, agent.personality]),
          ),
        },
        onChunk,
      });
      cancelPaint();
      commitBuffer();
      if (sendEpochOf(sessionId) !== epoch) return true;
      const replyAt = Date.now();
      const activeRound = rounds[activeRoundIndex];
      if (activeRound) recordRoundThinkingMs(activeRound, replyAt);
      const measuredRounds = snapshotRounds();
      const duration = thinkingDurationMs(thinkingStartedAt, thinkingEndedAt ?? replyAt);
      const turnMs = Math.max(0, replyAt - turnStartedAt);
      const withAssistant = get().sessions.map((session) => {
        if (session.id !== sessionId) return session;
        const index = session.messages.findIndex((message) => message.id === assistantId);
        const touched = withCheckpoint(session, turnId, result.checkpointId, result.files);
        if (index < 0) {
          return {
            ...touched,
            preview: result.content,
            updatedAt: replyAt,
            messages: [
              ...session.messages,
              {
                id: assistantId,
                role: "assistant" as const,
                content: result.content,
                reasoning: result.reasoning,
                reasoningSignature: result.reasoningSignature,
                thinkingMs: duration,
                turnMs,
                toolRounds: keepMeasuredThinking(result.toolRounds, measuredRounds),
              },
            ],
          };
        }
        const messages = session.messages.slice();
        const current = messages[index];
        if (!current) return session;
        messages[index] = {
          ...withoutAskFlags(current),
          content: result.content || current.content,
          reasoning: result.reasoning,
          reasoningSignature: result.reasoningSignature || current.reasoningSignature,
          thinkingMs: duration ?? current.thinkingMs,
          turnMs,
          toolCalls: undefined,
          toolRounds: keepMeasuredThinking(result.toolRounds, measuredRounds),
          streaming: false,
        };
        return {
          ...touched,
          preview: messages[index]?.content ?? result.content,
          updatedAt: replyAt,
          messages,
        };
      });
      const stillSending = get().sendingSessionIds.includes(sessionId);
      const leftSending = get().sendingSessionIds.filter((id) => id !== sessionId);
      set({
        sessions: withAssistant,
        ...(stillSending
          ? { sending: leftSending.length > 0, sendingSessionIds: leftSending }
          : {}),
      });
      const active = get().activeSessionId ?? sessionId;
      void persistSnapshot(snapshotFromState(withAssistant, active));
      if (stillSending) {
        const finished = withAssistant
          .find((session) => session.id === sessionId)
          ?.messages.find((message) => message.id === assistantId);
        if (finished && !finished.interrupted) {
          void notifyResponseFinished(finished.content);
        }
        await get().drainQueuedAction(sessionId);
        get().flushQueued();
      }
      return true;
    } catch (error) {
      cancelPaint();
      if (sendEpochOf(sessionId) !== epoch) return true;
      if (get().sendingSessionIds.includes(sessionId)) {
        const cancelled = ipcErrorMessage(error).toLowerCase().includes("interrupted by user");
        const turnMs = Math.max(0, Date.now() - turnStartedAt);
        const nextSessions = get().sessions.map((session) => {
          if (session.id !== sessionId) return session;
          return {
            ...session,
            messages: session.messages.map((message) =>
              message.streaming
                ? {
                    ...withoutAskFlags(message),
                    streaming: false,
                    interrupted: cancelled || message.interrupted,
                    turnMs,
                  }
                : message,
            ),
          };
        });
        const left = get().sendingSessionIds.filter((id) => id !== sessionId);
        set({
          sessions: nextSessions,
          sending: left.length > 0,
          sendingSessionIds: left,
          interruptArmedAt: null,
          error: cancelled ? undefined : ipcErrorMessage(error),
          canRetry: !cancelled,
        });
        void persistSnapshot(snapshotFromState(nextSessions, sessionId));
        await get().drainQueuedAction(sessionId);
        get().flushQueued();
      }
      return true;
    }
  },

  enqueue: (text, mode, attachments) => {
    const trimmed = text.trim();
    const pending = attachments ?? [];
    if ((!trimmed && (mode === "shell" || pending.length === 0)) || !get().hydrated) return;
    const ensured = ensureSession(get().sessions, get().activeSessionId);
    if (ensured.activeSessionId !== get().activeSessionId) {
      set({ sessions: ensured.sessions, activeSessionId: ensured.activeSessionId });
      void persistSnapshot(snapshotFromState(ensured.sessions, ensured.activeSessionId));
    }
    const sessionId = ensured.activeSessionId;
    if (!sessionId) return;
    set({
      queued: [
        ...get().queued,
        {
          id: nextId(),
          sessionId,
          text: trimmed,
          mode,
          ...(pending.length > 0 ? { attachments: pending } : {}),
        },
      ],
    });
    get().flushQueued();
  },

  removeQueued: (id) => {
    queueAttempts.delete(id);
    set({ queued: get().queued.filter((item) => item.id !== id) });
  },

  editQueued: (id) => {
    const item = get().queued.find((entry) => entry.id === id);
    if (!item) return;
    queueAttempts.delete(id);
    const composer = useComposerStore.getState();
    composer.setValue(item.text);
    if (item.attachments && item.attachments.length > 0) {
      composer.setAttachments(item.attachments);
    }
    if (composer.mode !== item.mode) {
      composer.setMode(item.mode);
    }
    set({ queued: get().queued.filter((entry) => entry.id !== id) });
  },

  flushQueued: () => {
    const queued = get().queued;
    const next = queued.find(
      (item) =>
        !isSessionBusy(get(), item.sessionId) &&
        (queueAttempts.get(item.id) ?? 0) < QUEUE_MAX_ATTEMPTS,
    );
    if (!next) return;
    set({ queued: queued.filter((item) => item.id !== next.id) });
    const started =
      next.mode === "shell"
        ? get().runShell(next.text, next.sessionId)
        : get().send(next.text, next.sessionId, next.attachments);
    void started.then(
      (ok) => {
        if (ok) {
          queueAttempts.delete(next.id);
          return;
        }
        // A queued message that cannot start stays in the queue. Retrying it in a
        // loop would starve the event loop and freeze the window.
        const attempts = (queueAttempts.get(next.id) ?? 0) + 1;
        queueAttempts.set(next.id, attempts);
        const current = get().queued;
        if (!current.some((item) => item.id === next.id)) {
          set({ queued: [next, ...current] });
        }
        if (attempts >= QUEUE_MAX_ATTEMPTS) {
          console.warn("queued message could not start and stays queued", next.id);
          return;
        }
        if (!isSessionBusy(get(), next.sessionId)) get().flushQueued();
      },
      (error: unknown) => {
        console.warn("queued task failed", error);
        get().flushQueued();
      },
    );
  },

  sendQueuedNow: async (id) => {
    if (get().queued.length === 0) return;
    if (id) {
      const current = get().queued;
      const item = current.find((entry) => entry.id === id);
      if (!item) return;
      set({ queued: [item, ...current.filter((entry) => entry.id !== id)] });
    }
    // The chat of the message that goes now is the one that is interrupted.
    const target = get().queued[0];
    if (target && isSessionBusy(get(), target.sessionId)) {
      try {
        await invoke<boolean>("cancel_running_task", { sessionId: target.sessionId });
      } catch (error) {
        console.warn("cancel_running_task failed", error);
      }
      set({ interruptArmedAt: null });
    }
    get().flushQueued();
  },

  offerAction: (commandId) => {
    if (get().pendingCommand) return;
    const sessionId = get().activeSessionId;
    if (!sessionId) return;
    if (
      (commandId === "undo" || commandId === "redo" || commandId === "compact") &&
      isSessionBusy(get(), sessionId)
    ) {
      set({ actionChoice: { sessionId, commandId } });
      return;
    }
    set({ actionChoice: null });
    if (commandId === "undo") {
      useRewindConfirmStore.getState().requestRewind();
      return;
    }
    if (commandId === "redo") {
      void get().redo();
      return;
    }
    if (commandId === "stop") {
      void get().interruptActiveTask();
      return;
    }
    if (commandId === "compact") {
      void get().compactActive();
    }
  },

  resolveActionChoice: (interrupt) => {
    const choice = get().actionChoice;
    if (!choice) return;
    set({ actionChoice: null, queuedAction: choice });
    if (interrupt) void get().interruptActiveTask();
  },

  drainQueuedAction: async (sessionId) => {
    const queued = get().queuedAction;
    if (!queued || queued.sessionId !== sessionId) return;
    if (isSessionBusy(get(), sessionId)) return;
    set({ queuedAction: null });
    if (queued.commandId === "undo") {
      useRewindConfirmStore.getState().requestRewind();
      return;
    }
    if (queued.commandId === "redo") {
      await get().redo();
      return;
    }
    if (queued.commandId === "compact") await get().compactActive();
  },

  interruptActiveTask: async () => {
    const state = get();
    const active = state.activeSessionId;
    const sessionId =
      (active && state.sendingSessionIds.includes(active) ? active : undefined) ??
      (active && state.shellRunningSessionIds.includes(active) ? active : undefined) ??
      state.sendingSessionIds[0] ??
      state.shellRunningSessionIds[0];
    if (!sessionId) return false;
    beginCommand(sessionId, "stop");
    try {
      await invoke<boolean>("cancel_running_task", { sessionId });
    } catch (error) {
      console.warn("cancel_running_task failed", error);
    }
    set({ interruptArmedAt: null });
    endCommand();
    return true;
  },

  armInterrupt: () => {
    set({ interruptArmedAt: Date.now() });
  },

  disarmInterrupt: () => {
    if (get().interruptArmedAt !== null) set({ interruptArmedAt: null });
  },

  rewindTo: async (messageId) => {
    const { sessions, activeSessionId } = get();
    const sessionId = activeSessionId;
    if (!sessionId) return false;
    if (isSessionBusy(get(), sessionId)) return false;
    beginCommand(sessionId, "undo");
    try {
      const session = sessions.find((item) => item.id === sessionId);
      if (!session) return false;
      const messages = sessionMessages(session);
      const index = messages.findIndex((message) => message.id === messageId);
      if (index < 0 || messages[index]?.role !== "user") return false;
      const removed = messages.slice(index);
      const kept = messages.slice(0, index);
      const turnIds = new Set(
        removed.filter((message) => message.role === "user").map((message) => message.id),
      );
      const checkpoints = (session.fileCheckpoints ?? []).filter((checkpoint) =>
        turnIds.has(checkpoint.turnId),
      );
      let skipped: string[] = [];
      if (isTauri() && checkpoints.length > 0) {
        try {
          const outcomes = await rollbackCheckpoints(sessionId, checkpoints, "before");
          skipped = outcomes.filter((item) => !item.restored).map((item) => item.path);
        } catch (error) {
          set({ error: ipcErrorMessage(error) });
          return false;
        }
      }
      if (isSessionBusy(get(), sessionId)) {
        await putCheckpointBack(sessionId, checkpoints, "after");
        return false;
      }
      const currentTodos = cloneTodos(session.todos ?? todosFromMessages(messages));
      const restoredTodos = todosFromMessages(kept);
      const nextSessions = sortSessions(
        patchActiveSession(get().sessions, sessionId, (item) => ({
          ...item,
          messages: kept,
          preview: previewFromMessages(kept),
          updatedAt: Date.now(),
          todos: restoredTodos,
          fileCheckpoints: (item.fileCheckpoints ?? []).filter(
            (checkpoint) => !turnIds.has(checkpoint.turnId),
          ),
          redo: {
            messages: removed,
            checkpoints,
            todos: currentTodos,
            ...(session.modelContext ? { modelContext: session.modelContext } : {}),
          },
          modelContext: trimModelContext(session.modelContext, kept),
        })),
      );
      set({
        sessions: nextSessions,
        error:
          skipped.length > 0
            ? i18n.t("chat.rewind.skipped", { paths: skipped.join(", ") })
            : undefined,
      });
      void persistSnapshot(snapshotFromState(nextSessions, sessionId));
      return true;
    } finally {
      endCommand();
    }
  },

  redo: async () => {
    const { sessions, activeSessionId } = get();
    const sessionId = activeSessionId;
    if (!sessionId) return false;
    if (isSessionBusy(get(), sessionId)) return false;
    beginCommand(sessionId, "redo");
    try {
      const session = sessions.find((item) => item.id === sessionId);
      const redo = session?.redo;
      if (!session || !redo || redo.messages.length === 0) return false;
      let skipped: string[] = [];
      if (isTauri() && redo.checkpoints.length > 0) {
        try {
          const outcomes = await rollbackCheckpoints(sessionId, redo.checkpoints, "after");
          skipped = outcomes.filter((item) => !item.restored).map((item) => item.path);
        } catch (error) {
          set({ error: ipcErrorMessage(error) });
          return false;
        }
      }
      if (isSessionBusy(get(), sessionId)) {
        await putCheckpointBack(sessionId, redo.checkpoints, "before");
        return false;
      }
      const nextSessions = sortSessions(
        patchActiveSession(get().sessions, sessionId, (item) => {
          const messages = [...sessionMessages(item), ...redo.messages];
          return {
            ...item,
            messages,
            preview: previewFromMessages(messages),
            updatedAt: Date.now(),
            todos: redo.todos !== undefined ? cloneTodos(redo.todos) : item.todos,
            fileCheckpoints: [...(item.fileCheckpoints ?? []), ...redo.checkpoints],
            modelContext: redo.modelContext ?? item.modelContext,
            redo: undefined,
          };
        }),
      );
      set({
        sessions: nextSessions,
        error:
          skipped.length > 0
            ? i18n.t("chat.rewind.skipped", { paths: skipped.join(", ") })
            : undefined,
      });
      void persistSnapshot(snapshotFromState(nextSessions, sessionId));
      return true;
    } finally {
      endCommand();
    }
  },

  retryFrom: async (messageId) => {
    const sessionId = get().activeSessionId;
    if (!sessionId) return false;
    const session = get().sessions.find((item) => item.id === sessionId);
    if (!session) return false;
    const message = sessionMessages(session).find((item) => item.id === messageId);
    if (!message || message.role !== "user") return false;
    const text = message.content;
    const attachments = message.attachments;
    const rewound = await get().rewindTo(messageId);
    if (!rewound) return false;
    return get().send(text, sessionId, attachments);
  },

  runShell: async (text, targetSessionId) => {
    const trimmed = text.trim();
    if (!trimmed || !get().hydrated) return false;

    let sessions = get().sessions;
    let sessionId = targetSessionId ?? get().activeSessionId;
    if (targetSessionId) {
      if (!sessions.some((session) => session.id === targetSessionId)) return false;
    } else {
      const ensured = ensureSession(sessions, sessionId);
      if (ensured.activeSessionId !== get().activeSessionId) {
        set({ sessions: ensured.sessions, activeSessionId: ensured.activeSessionId });
        void persistSnapshot(snapshotFromState(ensured.sessions, ensured.activeSessionId));
      }
      sessions = ensured.sessions;
      sessionId = ensured.activeSessionId;
    }
    if (!sessionId) return false;
    if (!sessions.some((session) => session.id === sessionId)) return false;
    // The chat that is running a shell is the only one that cannot start one.
    if (isSessionBusy(get(), sessionId)) return false;

    const stickActive = get().activeSessionId === sessionId || get().activeSessionId === null;
    set({
      shellRunning: true,
      shellRunningSessionIds: [...get().shellRunningSessionIds, sessionId],
      error: undefined,
      ...(stickActive ? { activeSessionId: sessionId } : {}),
    });

    const workspaceRoot = await invoke<string | null>("get_workspace_path").catch(() => null);
    if (!workspaceRoot) {
      const left = get().shellRunningSessionIds.filter((id) => id !== sessionId);
      set({
        shellRunning: left.length > 0,
        shellRunningSessionIds: left,
        error: i18n.t("chat.shell.needsWorkspace"),
        canRetry: false,
      });
      get().flushQueued();
      return true;
    }

    if (!get().shellRunningSessionIds.includes(sessionId)) return true;
    let resolvedCommand: string;
    try {
      resolvedCommand = await resolveOutgoingMentions(trimmed, workspaceRoot, "shell");
    } catch (error) {
      const left = get().shellRunningSessionIds.filter((id) => id !== sessionId);
      set({
        shellRunning: left.length > 0,
        shellRunningSessionIds: left,
        error: ipcErrorMessage(error),
        canRetry: false,
      });
      get().flushQueued();
      return true;
    }
    if (!get().shellRunningSessionIds.includes(sessionId)) return true;
    const latest = get().sessions.find((session) => session.id === sessionId);
    if (!latest) {
      const left = get().shellRunningSessionIds.filter((id) => id !== sessionId);
      set({ shellRunning: left.length > 0, shellRunningSessionIds: left });
      get().flushQueued();
      return true;
    }

    const now = Date.now();
    const isFirstMessage = sessionMessages(latest).length === 0;
    const userMessageId = nextId();
    const upsertShellMessage = (
      content: string,
      streaming: boolean,
      options: { shellAiSummary?: string; preview?: string } = {},
    ): SessionRecord[] => {
      const nextSessions = sortSessions(
        patchActiveSession(get().sessions, sessionId, (session) => {
          const messages = sessionMessages(session).slice();
          const idx = messages.findIndex((message) => message.id === userMessageId);
          const current = idx >= 0 ? messages[idx] : undefined;
          const summary = options.shellAiSummary;
          if (current) {
            messages[idx] = {
              ...current,
              content,
              streaming,
              ...(summary === undefined ? {} : { shellAiSummary: summary }),
            };
          } else {
            messages.push({
              id: userMessageId,
              role: "user",
              kind: "shell",
              content,
              streaming,
              ...(summary === undefined ? {} : { shellAiSummary: summary }),
            });
          }
          return {
            ...session,
            preview: options.preview ?? resolvedCommand,
            updatedAt: Date.now(),
            messages,
          };
        }),
      );
      set({
        sessions: nextSessions,
        ...(stickActive ? { activeSessionId: sessionId } : {}),
      });
      return nextSessions;
    };
    const withPreview = sortSessions(
      patchActiveSession(get().sessions, sessionId, (session) => ({
        ...session,
        preview: resolvedCommand,
        updatedAt: now,
      })),
    );
    set({
      sessions: withPreview,
      ...(stickActive ? { activeSessionId: sessionId } : {}),
    });
    let revealTimer = 0;
    const clearRevealTimer = (): void => {
      if (revealTimer === 0) return;
      window.clearTimeout(revealTimer);
      revealTimer = 0;
    };
    revealTimer = window.setTimeout(() => {
      revealTimer = 0;
      if (!get().shellRunningSessionIds.includes(sessionId)) return;
      const next = upsertShellMessage(formatShellMessage(resolvedCommand, ""), true);
      void persistSnapshot(snapshotFromState(next, get().activeSessionId ?? sessionId));
    }, SHELL_REVEAL_DELAY_MS);

    if (isFirstMessage && !latest.title) {
      void generateSessionTitle(sessionId, trimmed).then((title) => {
        const nextSessions = sortSessions(
          patchActiveSession(get().sessions, sessionId, (session) => ({
            ...session,
            title,
          })),
        );
        set({ sessions: nextSessions });
        const active = get().activeSessionId ?? sessionId;
        void persistSnapshot(snapshotFromState(nextSessions, active));
      });
    }

    const streamBuffer: { stdout: string; stderr: string } = { stdout: "", stderr: "" };

    const displayStream = (): string => {
      const parts: string[] = [];
      if (streamBuffer.stdout.length > 0) parts.push(streamBuffer.stdout.replace(/\n$/, ""));
      if (streamBuffer.stderr.length > 0) {
        parts.push(`stderr:\n${streamBuffer.stderr.replace(/\n$/, "")}`);
      }
      return parts.join("\n\n");
    };

    const applyShellStream = (): void => {
      clearRevealTimer();
      upsertShellMessage(formatShellMessage(resolvedCommand, displayStream()), true);
    };

    let streamFrame = 0;
    const cancelStreamFrame = (): void => {
      if (streamFrame === 0) return;
      cancelAnimationFrame(streamFrame);
      streamFrame = 0;
    };
    const scheduleShellStream = (): void => {
      if (streamFrame !== 0) return;
      streamFrame = requestAnimationFrame(() => {
        streamFrame = 0;
        if (!get().shellRunningSessionIds.includes(sessionId)) return;
        applyShellStream();
      });
    };

    const applyShellMessage = (content: string, shellAiSummary?: string, error?: string): void => {
      clearRevealTimer();
      const nextSessions = upsertShellMessage(content, false, {
        ...(shellAiSummary === undefined ? {} : { shellAiSummary }),
        preview: content,
      });
      const stillRunning = get().shellRunningSessionIds.includes(sessionId);
      const left = get().shellRunningSessionIds.filter((id) => id !== sessionId);
      set({
        sessions: nextSessions,
        ...(stillRunning ? { shellRunning: left.length > 0, shellRunningSessionIds: left } : {}),
        ...(stillRunning ? { interruptArmedAt: null } : {}),
        error,
        canRetry: false,
      });
      const active = get().activeSessionId ?? sessionId;
      void persistSnapshot(snapshotFromState(nextSessions, active));
      if (stillRunning) {
        void get()
          .drainQueuedAction(sessionId)
          .finally(() => get().flushQueued());
      }
    };

    const onChunk = new Channel<ShellChunk>();
    onChunk.onmessage = (chunk) => {
      if (!get().shellRunningSessionIds.includes(sessionId)) return;
      if (chunk.kind === "stdout") streamBuffer.stdout += chunk.text;
      else if (chunk.kind === "stderr") streamBuffer.stderr += chunk.text;
      scheduleShellStream();
    };

    try {
      const result = await runShellCommand(
        {
          command: resolvedCommand,
          sessionId,
          shell: useSettingsStore.getState().shellProgram || undefined,
        },
        onChunk,
      );
      cancelStreamFrame();
      const output = buildShellResultContent(result);
      const aiOutput = summarizeShellResultForAi(result);
      const finalOutput = result.cancelled ? appendInterruptedFooter(output) : output;
      const finalAiOutput = result.cancelled ? appendInterruptedFooter(aiOutput) : aiOutput;
      const content = formatShellMessage(resolvedCommand, finalOutput);
      applyShellMessage(
        content,
        finalAiOutput !== finalOutput
          ? formatShellMessage(resolvedCommand, finalAiOutput)
          : undefined,
      );
    } catch (error) {
      cancelStreamFrame();
      const errorMessage = ipcErrorMessage(error);
      const failed = i18n.t("chat.shell.failed", { error: errorMessage });
      applyShellMessage(formatShellMessage(resolvedCommand, failed), failed, errorMessage);
    }
    return true;
  },

  retryLast: () => {
    if (!get().canRetry || !get().hydrated) return;
    if (!useSelectionStore.getState().selection || !isTauri()) return;
    const sessionId = get().activeSessionId;
    if (!sessionId || isSessionBusy(get(), sessionId)) return;
    const session = get().sessions.find((item) => item.id === sessionId);
    if (!session) return;
    let messages = sessionMessages(session);
    const last = messages[messages.length - 1];
    if (!last) return;
    if (last.role === "assistant") messages = messages.slice(0, -1);
    const prompt = messages[messages.length - 1];
    if (!prompt || prompt.role !== "user" || prompt.kind === "shell") return;
    if (messages.length !== sessionMessages(session).length) {
      const nextSessions = sortSessions(
        patchActiveSession(get().sessions, sessionId, (item) => ({
          ...item,
          messages,
          preview: previewFromMessages(messages),
          updatedAt: Date.now(),
        })),
      );
      set({ sessions: nextSessions, error: undefined, canRetry: false });
      void persistSnapshot(snapshotFromState(nextSessions, sessionId));
    } else {
      set({ error: undefined, canRetry: false });
    }
    void get().send("", sessionId, undefined, {
      assistantId: nextId(),
      resumeConfirmed: false,
    });
  },

  compactActive: async () => {
    if (!get().hydrated || !isTauri()) return;
    const sessionId = get().activeSessionId;
    if (!sessionId) return;
    if (isSessionBusy(get(), sessionId)) {
      set({ error: i18n.t("chat.compact.busy"), canRetry: false });
      return;
    }
    beginCommand(sessionId, "compact");
    try {
      const selection = useSelectionStore.getState().selection;
      const session = get().sessions.find((item) => item.id === sessionId);
      if (!selection || !session) {
        set({ error: i18n.t("chat.compact.failed"), canRetry: false });
        return;
      }
      set({ error: undefined, canRetry: false });
      const result = await compactHistory(
        sessionId,
        sessionMessages(session),
        "",
        [],
        selection,
        true,
      );
      if (result.outcome === "compacted") return;
      set({
        error: i18n.t(result.outcome === "failed" ? "chat.compact.failed" : "chat.compact.nothing"),
        canRetry: false,
      });
    } finally {
      endCommand();
    }
  },

  rewindLastUserMessage: () => {
    const { sessions, activeSessionId } = get();
    const sessionId = activeSessionId;
    if (!sessionId) return;
    const session = sessions.find((item) => item.id === sessionId);
    if (!session) return;
    let lastUserId: string | null = null;
    const messages = sessionMessages(session);
    for (let i = messages.length - 1; i >= 0; i -= 1) {
      const message = messages[i];
      if (message?.role === "user") {
        lastUserId = message.id;
        break;
      }
    }
    if (!lastUserId) return;
    void get().rewindTo(lastUserId);
  },
}));

export const selectActiveSession = (state: SessionsStore): SessionRecord | null => {
  const { sessions, activeSessionId } = state;
  if (!activeSessionId) return null;
  return sessions.find((session) => session.id === activeSessionId) ?? null;
};

const EMPTY_MESSAGES: ChatMessage[] = [];

export const selectActiveMessages = (state: SessionsStore): ChatMessage[] => {
  const messages = sessionMessages(selectActiveSession(state));
  return messages.length > 0 ? messages : EMPTY_MESSAGES;
};
