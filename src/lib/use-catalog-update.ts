import { useCallback, useRef, useState } from "react";
import { resolveAppGenerationModel } from "@/lib/app-generation";
import { cancelCatalogUpdate, newCatalogRunId, runCatalogUpdate } from "@/lib/catalog-update";
import { useProvidersStore } from "@/lib/providers";
import { parseToolChunkText, parseToolResultChunk, type ChatChunk } from "@/types/chat";

export type CatalogRunState = {
  running: boolean;
  lines: string[];
  content: string;
  /** `noModel` when the app generation model is missing, otherwise the error text. */
  error?: string;
};

const emptyRun: CatalogRunState = { running: false, lines: [], content: "" };

export const useCatalogUpdate = () => {
  const [run, setRun] = useState<CatalogRunState>(emptyRun);
  const runIdRef = useRef("");

  const start = useCallback(async (providerId: string): Promise<void> => {
    const model = resolveAppGenerationModel();
    if (!model) {
      setRun({ ...emptyRun, error: "noModel" });
      return;
    }
    const runId = newCatalogRunId();
    runIdRef.current = runId;
    setRun({ running: true, lines: [], content: "" });
    const result = await runCatalogUpdate(providerId, model, runId, (chunk: ChatChunk) => {
      if (chunk.kind === "content") {
        setRun((prev) => ({ ...prev, content: prev.content + chunk.text }));
        return;
      }
      if (chunk.kind === "tool") {
        const call = parseToolChunkText(chunk.text);
        setRun((prev) => ({ ...prev, lines: [...prev.lines, call.name] }));
        return;
      }
      if (chunk.kind === "tool_result") {
        const call = parseToolResultChunk(chunk.text);
        if (!call) return;
        const output = (call.output ?? "").trim().split("\n").slice(0, 2).join(" ").slice(0, 200);
        setRun((prev) => ({ ...prev, lines: [...prev.lines, `${call.name}: ${output}`] }));
      }
    });
    if (result.result) {
      // The run filled the catalog and the provider. The panel shows the new models.
      await useProvidersStore.getState().load();
    }
    setRun((prev) => ({ ...prev, running: false, error: result.error }));
  }, []);

  const cancel = useCallback(async (): Promise<void> => {
    await cancelCatalogUpdate(runIdRef.current);
  }, []);

  return { run, start, cancel };
};
