// A handler that returns false keeps its dialog open and holds the dialogs under it.
type DialogCloseHandler = () => boolean;

type DialogEntry = {
  id: string;
  close: DialogCloseHandler;
  closing: boolean;
};

const stack: DialogEntry[] = [];
const listeners = new Set<() => void>();
let openPopovers = 0;

const emit = (): void => {
  for (const listener of listeners) listener();
};

export const subscribeDialogs = (listener: () => void): (() => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};

// Same id updates close in place. Pop-then-push would move a covered dialog above the one on screen.
export const bindDialog = (id: string, close: DialogCloseHandler): void => {
  const existing = stack.find((entry) => entry.id === id);
  if (existing) {
    existing.close = close;
    return;
  }
  stack.push({ id, close, closing: false });
  emit();
};

export const releaseDialog = (id: string): void => {
  const index = stack.findIndex((entry) => entry.id === id);
  if (index < 0) return;
  stack.splice(index, 1);
  emit();
};

export const markDialogClosing = (id: string): void => {
  const entry = stack.find((item) => item.id === id);
  if (!entry || entry.closing) return;
  entry.closing = true;
  emit();
};

// A dialog that is fading out is not the top one. The dialog under it takes over at once.
export const topDialogId = (): string | null => {
  for (let index = stack.length - 1; index >= 0; index -= 1) {
    const entry = stack[index];
    if (!entry || entry.closing) continue;
    return entry.id;
  }
  return null;
};

export const hasOpenDialogs = (): boolean => stack.some((entry) => !entry.closing);

export const closeTopDialog = (): boolean => {
  for (let index = stack.length - 1; index >= 0; index -= 1) {
    const entry = stack[index];
    if (!entry || entry.closing) continue;
    if (!entry.close()) return false;
    entry.closing = true;
    return true;
  }
  return false;
};

export const closeAllDialogs = (): void => {
  const entries: DialogEntry[] = [];
  for (let index = stack.length - 1; index >= 0; index -= 1) {
    const entry = stack[index];
    if (!entry || entry.closing) continue;
    entries.push(entry);
  }
  for (const entry of entries) {
    if (!entry.close()) return;
    entry.closing = true;
  }
};

// A popover lives outside the dialog surface. It takes the first Escape.
export const registerPopover = (): (() => void) => {
  openPopovers += 1;
  return () => {
    openPopovers = Math.max(0, openPopovers - 1);
  };
};

export const hasOpenPopover = (): boolean => openPopovers > 0;
