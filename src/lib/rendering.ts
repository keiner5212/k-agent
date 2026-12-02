import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { isTauri } from "@/lib/platform";
import { flushSettings, useSettingsStore } from "@/lib/settings";

export type GpuDevice = {
  id: string;
  vendor: string;
  kind: string;
  driver: string;
};

export type RenderingBootState = {
  hardwareAccelerationEnabled: boolean;
  gpuDevice: string;
};

type RenderingStore = {
  gpus: GpuDevice[];
  detecting: boolean;
  boot: RenderingBootState | null;
  load: () => Promise<void>;
};

export const useRenderingStore = create<RenderingStore>((set, get) => ({
  gpus: [],
  detecting: false,
  boot: null,

  load: async () => {
    if (!isTauri()) return;
    if (get().detecting) return;
    set({ detecting: true });
    try {
      const [gpus, boot] = await Promise.all([
        invoke<GpuDevice[]>("list_gpus"),
        invoke<RenderingBootState>("rendering_state"),
      ]);
      set({ gpus, boot, detecting: false });
    } catch (error) {
      console.warn("rendering state load failed", error);
      set({ detecting: false });
    }
  },
}));

export const useRestartPending = (): boolean => {
  const hydrated = useSettingsStore((state) => state.hydrated);
  const hardwareAccelerationEnabled = useSettingsStore(
    (state) => state.hardwareAccelerationEnabled,
  );
  const gpuDevice = useSettingsStore((state) => state.gpuDevice);
  const boot = useRenderingStore((state) => state.boot);
  if (!hydrated) return false;
  return (
    boot !== null &&
    (boot.hardwareAccelerationEnabled !== hardwareAccelerationEnabled ||
      boot.gpuDevice !== gpuDevice)
  );
};

export const relaunchApp = async (): Promise<void> => {
  if (!isTauri()) {
    console.warn("relaunch_app skipped: not running in Tauri");
    return;
  }
  await flushSettings();
  try {
    await invoke("relaunch_app");
  } catch (error) {
    console.warn("relaunch_app failed", error);
  }
};
