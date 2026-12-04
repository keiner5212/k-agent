/// The next enabled tab index of a strip, wrapping at both ends.
export const nextTabIndex = (
  count: number,
  from: number,
  step: number,
  isEnabled: (index: number) => boolean,
): number => {
  if (count <= 0) return from;
  for (let offset = 1; offset <= count; offset += 1) {
    const index = (((from + step * offset) % count) + count) % count;
    if (isEnabled(index)) return index;
  }
  return from;
};

/// The step of an arrow key on a tab strip, or 0 for any other key.
export const tabStep = (key: string): number =>
  key === "ArrowRight" ? 1 : key === "ArrowLeft" ? -1 : 0;
