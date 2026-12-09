export function nextZoomPercent(current: number, direction: -1 | 1, maximum: number) {
  const step = direction === -1
    ? Math.ceil(current / 25) - 1
    : Math.floor(current / 25) + 1;
  return Math.min(maximum, Math.max(25, step * 25));
}
