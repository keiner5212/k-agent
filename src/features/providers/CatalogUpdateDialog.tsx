import { useEffect, useRef, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Dialog } from "@/components/Dialog";
import { GlassButton } from "@/components/GlassButton";
import type { CatalogRunState } from "@/lib/use-catalog-update";
import type { Provider } from "@/types/providers";

type CatalogUpdateDialogProps = {
  provider: Provider | null;
  run: CatalogRunState;
  onRun: () => void;
  onCancel: () => void;
  onClose: () => void;
};

export const CatalogUpdateDialog = ({
  provider,
  run,
  onRun,
  onCancel,
  onClose,
}: CatalogUpdateDialogProps): ReactNode => {
  const { t } = useTranslation();
  const logRef = useRef<HTMLUListElement>(null);
  const contentRef = useRef<HTMLPreElement>(null);

  useEffect(() => {
    for (const node of [logRef.current, contentRef.current]) {
      if (node) node.scrollTop = node.scrollHeight;
    }
  }, [run.lines, run.content]);

  if (!provider) return null;
  const error = run.error === "noModel" ? t("providers.catalogUpdate.noModel") : run.error;
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      titleKey="providers.catalogUpdate.title"
      placement="center"
      size="default"
      dismissible={!run.running}
    >
      <div className="catalog-update">
        <p className="catalog-update__provider">
          {t("providers.catalogUpdate.provider", { name: provider.name })}
        </p>
        {error ? <p className="form-error">{error}</p> : null}
        <ul className="catalog-update__log" ref={logRef}>
          {run.lines.map((line, index) => (
            <li key={`${index}-${line}`}>{line}</li>
          ))}
        </ul>
        {run.content ? (
          <pre className="catalog-update__content" ref={contentRef}>
            {run.content}
          </pre>
        ) : null}
        <footer className="catalog-update__footer">
          {run.running ? (
            <GlassButton variant="secondary" onClick={onCancel}>
              {t("providers.catalogUpdate.cancel")}
            </GlassButton>
          ) : (
            <GlassButton variant="secondary" onClick={onClose}>
              {t("providers.close")}
            </GlassButton>
          )}
          <GlassButton variant="primary" onClick={onRun} disabled={run.running}>
            {run.running ? t("providers.catalogUpdate.running") : t("providers.catalogUpdate.run")}
          </GlassButton>
        </footer>
      </div>
    </Dialog>
  );
};
