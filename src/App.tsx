import { useCallback, useEffect, useState, type MouseEvent, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { GearButton } from "@/components/GearButton";
import { IconButton } from "@/components/IconButton";
import { WindowControls } from "@/components/WindowControls";
import { WindowResizeFrame } from "@/components/WindowResizeFrame";
import { AboutDialog } from "@/features/about/AboutDialog";
import { SettingsDialog } from "@/features/settings/SettingsDialog";
import { SessionsSidebar } from "@/features/sessions/SessionsSidebar";
import { ChatComposer } from "@/features/chat/ChatComposer";
import { ChatThread } from "@/features/chat/ChatThread";
import { ContextStrip } from "@/features/chat/ContextStrip";
import { RewindConfirmDialog } from "@/features/chat/RewindConfirmDialog";
import { ShellOutputDialog } from "@/features/chat/ShellOutputDialog";
import { EDITOR_SAVE_EVENT } from "@/lib/keybindings";
import { closeTopDialog } from "@/lib/dialog-stack";
import { useGlobalKeybindings } from "@/lib/use-global-keybindings";
import { useSettingsStore } from "@/lib/settings";
import { useRenderingStore } from "@/lib/rendering";
import { useComposerStore } from "@/lib/composer";
import { useMcpServersStore } from "@/lib/mcp-servers";
import { useProvidersStore } from "@/lib/providers";
import { useSessionsStore } from "@/lib/sessions";
import { useSelectionStore } from "@/lib/selected-model";
import { isTauri } from "@/lib/platform";
import { useWindowBoundsSync } from "@/lib/window-bounds";
import { Info, PanelLeftClose, PanelLeftOpen } from "lucide-react";
import type { KeybindingAction } from "@/types/settings";
import i18n from "@/i18n";

const startWindowDrag = (event: MouseEvent<HTMLElement>): void => {
  if (!isTauri() || event.button !== 0) return;
  const target = event.target;
  if (!(target instanceof Element)) return;
  if (
    target.closest(".app-titlebar__actions, .app-titlebar__sidebar, button, a, input, textarea")
  ) {
    return;
  }
  event.preventDefault();
  void invoke("window_start_drag").catch((error: unknown) => {
    console.warn("window_start_drag failed", error);
  });
};

const focusMainPane = (event: MouseEvent<HTMLElement>): void => {
  const target = event.target;
  if (!(target instanceof Element)) return;
  if (target.closest("button, a, input, textarea, select, [role='listbox'], [role='option']")) {
    return;
  }
  event.currentTarget.focus();
};

const blockOfficialShell = (event: KeyboardEvent): void => {
  const key = event.key.toLowerCase();
  const mod = event.ctrlKey || event.metaKey;
  const reload = key === "f5" || (mod && key === "r");
  const inspect =
    key === "f12" || (mod && event.shiftKey && (key === "i" || key === "j" || key === "c"));
  if (!reload && !inspect) return;
  event.preventDefault();
  event.stopPropagation();
};

export const App = (): ReactNode => {
  const { t } = useTranslation();
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
  const language = useSettingsStore((state) => state.language);
  const hydrate = useSettingsStore((state) => state.hydrate);
  const settingsHydrated = useSettingsStore((state) => state.hydrated);
  const setLastWorkspacePath = useSettingsStore((state) => state.setLastWorkspacePath);
  const sidebarOpen = useSettingsStore((state) => state.sessionSidebarOpen);
  const setSidebarOpen = useSettingsStore((state) => state.setSessionSidebarOpen);
  const hydrateSelection = useSelectionStore((state) => state.hydrate);
  const hydrateSessions = useSessionsStore((state) => state.hydrate);
  const hydrateMcp = useMcpServersStore((state) => state.load);
  const loadRendering = useRenderingStore((state) => state.load);
  const clearComposer = useComposerStore((state) => state.clear);
  const loadProviders = useProvidersStore((state) => state.load);
  const providers = useProvidersStore((state) => state.providers);
  const providersHydrated = useProvidersStore((state) => state.hydrated);
  const selectionHydrated = useSelectionStore((state) => state.hydrated);
  const reconcileSelection = useSelectionStore((state) => state.reconcileWithProviders);

  useEffect(() => {
    void hydrate();
  }, [hydrate]);

  useEffect(() => {
    void loadRendering();
  }, [loadRendering]);

  useEffect(() => {
    if (!import.meta.env.PROD) return;
    const blockMenu = (event: Event): void => {
      event.preventDefault();
    };
    window.addEventListener("keydown", blockOfficialShell, true);
    window.addEventListener("contextmenu", blockMenu);
    return () => {
      window.removeEventListener("keydown", blockOfficialShell, true);
      window.removeEventListener("contextmenu", blockMenu);
    };
  }, []);

  useEffect(() => {
    if (!settingsHydrated || !isTauri()) return;
    void invoke<string | null>("get_workspace_path").then((path) => {
      if (path) setLastWorkspacePath(path);
    });
  }, [setLastWorkspacePath, settingsHydrated]);

  useEffect(() => {
    void hydrateSelection();
  }, [hydrateSelection]);

  useEffect(() => {
    void hydrateMcp();
  }, [hydrateMcp]);

  useEffect(() => {
    void hydrateSessions();
  }, [hydrateSessions]);

  useEffect(() => {
    if (!isTauri()) return;
    void loadProviders();
  }, [loadProviders]);

  useEffect(() => {
    if (!selectionHydrated || !providersHydrated || !isTauri()) return;
    reconcileSelection(providers);
  }, [providers, providersHydrated, selectionHydrated, reconcileSelection]);

  useEffect(() => {
    if (i18n.language !== language) {
      void i18n.changeLanguage(language);
    }
  }, [language]);

  const handleAction = useCallback(
    (action: KeybindingAction) => {
      if (action === "settings.open") setSettingsOpen(true);
      else if (action === "settings.close") closeTopDialog();
      else if (action === "sidebar.toggle")
        setSidebarOpen(!useSettingsStore.getState().sessionSidebarOpen);
      else if (action === "chat.clear") clearComposer();
      else if (action === "editor.save") {
        window.dispatchEvent(new Event(EDITOR_SAVE_EVENT));
      }
    },
    [clearComposer, setSidebarOpen],
  );

  useGlobalKeybindings(handleAction);
  useWindowBoundsSync();

  return (
    <div className="app-shell" data-sidebar-open={sidebarOpen ? "true" : "false"}>
      <WindowResizeFrame />
      <header className="app-titlebar" onMouseDown={startWindowDrag}>
        <IconButton
          label={t("sessions.toggle")}
          onClick={() => setSidebarOpen(!sidebarOpen)}
          className="app-titlebar__sidebar"
        >
          {sidebarOpen ? (
            <PanelLeftClose size={14} strokeWidth={1.5} />
          ) : (
            <PanelLeftOpen size={14} strokeWidth={1.5} />
          )}
        </IconButton>
        <span className="app-titlebar__brand" data-tauri-drag-region>
          {t("app.name")}
        </span>
        <span className="app-titlebar__drag" data-tauri-drag-region aria-hidden="true" />
        <div className="app-titlebar__actions">
          <IconButton label={t("about.title")} onClick={() => setAboutOpen(true)}>
            <Info size={16} strokeWidth={1.5} />
          </IconButton>
          <GearButton onClick={() => setSettingsOpen(true)} />
          <WindowControls />
        </div>
      </header>
      <div className="app-body">
        <SessionsSidebar />
        <main className="app-main" aria-live="polite" tabIndex={-1} onMouseDown={focusMainPane}>
          <ChatThread />
          <ChatComposer />
          <ContextStrip />
        </main>
      </div>
      <SettingsDialog open={settingsOpen} onOpenChange={setSettingsOpen} />
      <AboutDialog open={aboutOpen} onOpenChange={setAboutOpen} />
      <RewindConfirmDialog />
      <ShellOutputDialog />
    </div>
  );
};
