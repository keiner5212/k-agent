import { useEffect, useMemo, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Folder, FileText, Pencil, Plus, RefreshCw, Trash2 } from "lucide-react";
import { GlassButton } from "@/components/GlassButton";
import { IconButton } from "@/components/IconButton";
import { Table, type TableColumn } from "@/components/Table";
import { highlightMatch, matchesQuery } from "@/lib/highlight";
import { builtinAgentContext } from "@/lib/builtin-agents";
import { useAgentsStore } from "@/lib/agents";
import { useSkillsStore } from "@/lib/skills";
import { nextTabIndex, tabStep } from "@/lib/tab-strip";
import { hydrateWorkspaceConfig } from "@/lib/workspace-config";
import { formatContextWindow } from "@/types/providers";
import type { AgentContext as AgentContextType, AgentMeta, AgentSkillRef } from "@/types/agents";
import { AgentFormDialog } from "./AgentFormDialog";
import { AgentPersonalityDialog } from "./AgentPersonalityDialog";
import { DeleteAgentDialog } from "./DeleteAgentDialog";

type Tab = "default" | "global";

type AgentsPanelProps = {
  query: string;
};

export const AgentsPanel = ({ query }: AgentsPanelProps): ReactNode => {
  const { t } = useTranslation();
  const contexts = useAgentsStore((state) => state.contexts);
  const loading = useAgentsStore((state) => state.loading);
  const error = useAgentsStore((state) => state.error);
  const refresh = useAgentsStore((state) => state.refresh);
  const createAgent = useAgentsStore((state) => state.create);
  const updateAgent = useAgentsStore((state) => state.update);
  const deleteAgent = useAgentsStore((state) => state.remove);
  const skillContexts = useSkillsStore((state) => state.contexts);

  const [tab, setTab] = useState<Tab>("default");
  const [createOpen, setCreateOpen] = useState(false);
  const [editTarget, setEditTarget] = useState<AgentMeta | null>(null);
  const [personalityTarget, setPersonalityTarget] = useState<AgentMeta | null>(null);
  const [defaultViewTarget, setDefaultViewTarget] = useState<AgentMeta | null>(null);
  const [defaultEditTarget, setDefaultEditTarget] = useState<AgentMeta | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<{ id: string } | null>(null);

  useEffect(() => {
    void hydrateWorkspaceConfig();
  }, []);

  const global = contexts.find((context) => context.kind === "global");
  const builtinContext = builtinAgentContext(t);
  const builtinAgents = builtinContext.agents;
  const active = tab === "global" ? global : undefined;
  const tabs: Array<{ id: Tab; count: number; available: boolean }> = [
    { id: "default", count: builtinAgents.length, available: true },
    { id: "global", count: global?.agents.length ?? 0, available: Boolean(global) },
  ];

  const availableSkills: AgentSkillRef[] = [];
  const globalSkills = skillContexts.find((context) => context.kind === "global");
  for (const skill of globalSkills?.skills ?? []) {
    availableSkills.push({ kind: "global", id: skill.id });
  }

  return (
    <section className="skills-panel">
      <header className="skills-panel__head">
        <h2 className="section__heading">{highlightMatch(t("agents.title"), query)}</h2>
        <p className="section__description">{highlightMatch(t("agents.description"), query)}</p>
        <IconButton
          className="skills-panel__refresh"
          label={t("agents.actions.refresh")}
          onClick={() => void refresh()}
          disabled={loading}
        >
          <RefreshCw size={14} strokeWidth={1.5} className={loading ? "spin" : undefined} />
        </IconButton>
      </header>

      {error ? <p className="form-error">{error}</p> : null}

      <div
        className="skills-panel__tabs"
        role="tablist"
        onKeyDown={(event) => {
          const step = tabStep(event.key);
          if (step === 0) return;
          event.preventDefault();
          const next = nextTabIndex(
            tabs.length,
            tabs.findIndex((entry) => entry.id === tab),
            step,
            (index) => tabs[index]?.available === true,
          );
          const entry = tabs[next];
          if (!entry) return;
          setTab(entry.id);
          event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus();
        }}
      >
        {tabs.map((entry) => {
          const labelKey =
            entry.id === "default" ? "agents.context.default" : "agents.context.global";
          const isActive = entry.id === tab;
          return (
            <button
              key={entry.id}
              id={`agents-panel-tab-${entry.id}`}
              type="button"
              role="tab"
              aria-selected={isActive}
              aria-controls="agents-panel-tab-panel"
              tabIndex={isActive ? 0 : -1}
              disabled={!entry.available}
              className="skills-panel__tab"
              data-active={isActive ? "true" : "false"}
              onClick={() => setTab(entry.id)}
            >
              <span className="skills-panel__tab-label">{t(labelKey)}</span>
              <span className="skills-panel__tab-count">{entry.count}</span>
            </button>
          );
        })}
      </div>

      <div
        id="agents-panel-tab-panel"
        role="tabpanel"
        aria-labelledby={`agents-panel-tab-${tab}`}
        className="skills-panel__panel"
        key={tab}
      >
        {tab === "default" ? (
          <AgentContextView
            context={builtinContext}
            readOnly
            hint={t("agents.builtin.hint")}
            query={query}
            onEdit={setDefaultEditTarget}
            onEditPersonality={setDefaultViewTarget}
          />
        ) : active ? (
          <AgentContextView
            context={active}
            query={query}
            onCreate={() => setCreateOpen(true)}
            onEdit={setEditTarget}
            onEditPersonality={setPersonalityTarget}
            onDelete={(agent) => setDeleteTarget({ id: agent.id })}
          />
        ) : (
          <p className="skills-panel__empty">{t("agents.emptyTab")}</p>
        )}
      </div>

      <AgentFormDialog
        open={createOpen}
        mode="create"
        kind="global"
        availableSkills={availableSkills}
        onOpenChange={setCreateOpen}
        onSubmit={async (input) => {
          if (!active) return "no root";
          const result = await createAgent(active.path, "global", input);
          if (result.error) return result.error;
          await refresh();
          return undefined;
        }}
      />

      <AgentFormDialog
        open={editTarget !== null}
        mode="edit"
        kind="global"
        availableSkills={availableSkills}
        initial={editTarget}
        onOpenChange={(open) => {
          if (!open) setEditTarget(null);
        }}
        onSubmit={async (input) => {
          if (!editTarget) return "no agent";
          const result = await updateAgent(editTarget.path, "global", input);
          if (result.error) return result.error;
          await refresh();
          return undefined;
        }}
      />

      <AgentPersonalityDialog
        open={personalityTarget !== null}
        agent={personalityTarget}
        onOpenChange={(open) => {
          if (!open) setPersonalityTarget(null);
        }}
        onSave={async (personality) => {
          if (!personalityTarget) return "no agent";
          const result = await updateAgent(personalityTarget.path, "global", {
            name: personalityTarget.id,
            description: personalityTarget.description,
            personality,
            skills: personalityTarget.skills,
            tools: personalityTarget.tools,
          });
          if (result.error) return result.error;
          await refresh();
          return undefined;
        }}
      />

      <AgentPersonalityDialog
        open={defaultViewTarget !== null}
        agent={defaultViewTarget}
        readOnly
        onOpenChange={(open) => {
          if (!open) setDefaultViewTarget(null);
        }}
      />

      <AgentFormDialog
        open={defaultEditTarget !== null}
        mode="edit"
        kind="builtin"
        availableSkills={[]}
        initial={defaultEditTarget}
        readOnly
        onOpenChange={(open) => {
          if (!open) setDefaultEditTarget(null);
        }}
        onSubmit={() => Promise.resolve(undefined)}
      />

      <DeleteAgentDialog
        open={deleteTarget !== null}
        agentName={deleteTarget?.id ?? ""}
        onOpenChange={(open) => {
          if (!open) setDeleteTarget(null);
        }}
        onConfirm={async () => {
          if (!deleteTarget || !active) return "missing target";
          const result = await deleteAgent(active.path, deleteTarget.id);
          if (result.error) return result.error;
          await refresh();
          return undefined;
        }}
      />
    </section>
  );
};

type AgentContextViewProps = {
  context: AgentContextType;
  query: string;
  readOnly?: boolean;
  hint?: string;
  onCreate?: () => void;
  onEdit?: (agent: AgentMeta) => void;
  onEditPersonality?: (agent: AgentMeta) => void;
  onDelete?: (agent: AgentMeta) => void;
};

const AgentContextView = ({
  context,
  query,
  readOnly = false,
  hint,
  onCreate,
  onEdit,
  onEditPersonality,
  onDelete,
}: AgentContextViewProps): ReactNode => {
  const { t } = useTranslation();
  const rows = useMemo(
    () => context.agents.filter((agent) => matchesQuery([agent.name, agent.description], query)),
    [context.agents, query],
  );
  const columns = useMemo(
    (): TableColumn<AgentMeta>[] => [
      {
        id: "name",
        header: t("agents.table.name"),
        className: "data-table__name",
        render: (agent) => highlightMatch(agent.name, query),
      },
      {
        id: "description",
        header: t("agents.table.description"),
        className: "data-table__desc",
        wrap: true,
        cellProps: (agent) => ({
          "data-empty": agent.description.trim() ? undefined : "true",
        }),
        render: (agent) =>
          agent.description.trim()
            ? highlightMatch(agent.description, query)
            : t("agents.table.noDescription"),
      },
      {
        id: "tokens",
        header: t("agents.table.tokens"),
        className: "data-table__tokens",
        render: (agent) =>
          t("agents.table.tokenValue", {
            value: formatContextWindow(agent.estimatedTokens),
          }),
      },
      {
        id: "actions",
        header: <span className="visually-hidden">{t("agents.table.actions")}</span>,
        className: "data-table__actions",
        render: (agent) => (
          <>
            {onEditPersonality ? (
              <IconButton
                label={
                  readOnly
                    ? t("agents.actions.viewPersonality")
                    : t("agents.actions.editPersonality")
                }
                onClick={() => onEditPersonality(agent)}
              >
                <FileText size={12} strokeWidth={1.5} />
              </IconButton>
            ) : null}
            {onEdit ? (
              <IconButton
                label={readOnly ? t("agents.form.viewTitle") : t("agents.actions.edit")}
                onClick={() => onEdit(agent)}
              >
                <Pencil size={12} strokeWidth={1.5} />
              </IconButton>
            ) : null}
            {!readOnly && onDelete ? (
              <IconButton label={t("agents.actions.delete")} onClick={() => onDelete(agent)}>
                <Trash2 size={12} strokeWidth={1.5} />
              </IconButton>
            ) : null}
          </>
        ),
      },
    ],
    [onDelete, onEdit, onEditPersonality, query, readOnly, t],
  );

  return (
    <article className="skill-context">
      <div className="skill-context__header">
        <Folder size={12} strokeWidth={1.5} />
        <span className="skill-context__path" title={context.path}>
          {context.path}
        </span>
        {!readOnly && onCreate ? (
          <GlassButton
            variant="primary"
            className="skill-context__new"
            onClick={onCreate}
            aria-label={t("agents.actions.create")}
          >
            <Plus strokeWidth={1.5} />
            {t("agents.actions.create")}
          </GlassButton>
        ) : null}
      </div>
      {hint ? <p className="skill-context__hint">{hint}</p> : null}
      {context.agents.length === 0 ? (
        <p className="skill-context__empty">{t("agents.empty")}</p>
      ) : rows.length === 0 ? (
        <p className="skill-context__empty">{t("agents.noMatches")}</p>
      ) : (
        <Table
          columns={columns}
          rows={rows}
          rowKey={(agent) => agent.id}
          rowTitle={(agent) => agent.path}
          layout="fixed"
          stickyHeader
          scrollable
          cellAlign="top"
        />
      )}
    </article>
  );
};
