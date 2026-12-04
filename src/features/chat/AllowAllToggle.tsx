import { useEffect, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Toggle } from "@/components/Toggle";
import { useSessionsStore } from "@/lib/sessions";

export const AllowAllToggle = (): ReactNode => {
  const { t } = useTranslation();
  const sessionId = useSessionsStore((state) => state.activeSessionId);
  const allowed = useSessionsStore((state) =>
    state.activeSessionId ? state.allowAllSessionIds.includes(state.activeSessionId) : false,
  );

  useEffect(() => {
    if (!sessionId) return;
    void useSessionsStore.getState().refreshAllowAll(sessionId);
  }, [sessionId]);

  if (!sessionId) return null;
  return (
    <span className="chat-composer__allow-all" title={t("chat.allowAll.hint")}>
      <span className="chat-composer__allow-all__label" aria-hidden="true">
        {t("chat.allowAll.label")}
      </span>
      <Toggle
        checked={allowed}
        onChange={(next) => {
          void useSessionsStore.getState().setAllowAll(sessionId, next);
        }}
        label={t("chat.allowAll.label")}
        description={t("chat.allowAll.description")}
        showLabel={false}
      />
    </span>
  );
};
