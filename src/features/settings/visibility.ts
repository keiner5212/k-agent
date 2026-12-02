import type { SettingItem } from "./registry";
import type { Platform } from "@/lib/platform";

export type SettingsRuntime = {
  platform: Platform;
  gpuCount: number;
  gpusDetecting: boolean;
  restartPending: boolean;
};

export const isSettingItemVisible = (item: SettingItem, runtime: SettingsRuntime): boolean => {
  if (item.type === "restartNotice") return runtime.restartPending;
  if (item.id === "hardwareAccelerationEnabled") {
    return runtime.platform === "linux" || runtime.platform === "windows";
  }
  if (item.id === "gpuDevice") {
    return runtime.platform === "linux" && (runtime.gpusDetecting || runtime.gpuCount >= 2);
  }
  return true;
};
