import { Channel, invoke } from "@tauri-apps/api/core";
import { DESKTOP_REQUIRED, ipcErrorMessage, isTauri } from "@/lib/platform";
import type { ChatChunk, SelectedModel } from "@/types/chat";

export type CatalogUpdateResult = {
  providerId: string;
  models: string[];
  summary: string;
};

export const newCatalogRunId = (): string => `catalog-${crypto.randomUUID()}`;

export const runCatalogUpdate = async (
  providerId: string,
  model: SelectedModel,
  runId: string,
  onChunk: (chunk: ChatChunk) => void,
): Promise<{ result?: CatalogUpdateResult; error?: string }> => {
  if (!isTauri()) return { error: DESKTOP_REQUIRED };
  const onChunkChannel = new Channel<ChatChunk>();
  onChunkChannel.onmessage = onChunk;
  try {
    const result = await invoke<CatalogUpdateResult>("run_catalog_update", {
      input: {
        providerId,
        modelProviderId: model.providerId,
        modelId: model.modelId,
        runId,
      },
      onChunk: onChunkChannel,
    });
    return { result };
  } catch (error) {
    return { error: ipcErrorMessage(error) };
  }
};

export const cancelCatalogUpdate = async (runId: string): Promise<void> => {
  if (!isTauri()) return;
  try {
    await invoke<boolean>("cancel_running_task", { sessionId: runId });
  } catch {
    // The run already ended.
  }
};
