// (#2701, #2703) Arrow-key movement over a chart's marks. The marks are one tab stop; arrows
// move inside it, so a chart with many marks does not take many presses of Tab to get past.

/**
 * The mark focus moves to from `index` of `count` marks, or `null` when the key is not a
 * movement key. `columns` lays the marks out as a grid; without it up/down act as left/right.
 */
export function nextMark(key: string, index: number, count: number, columns?: number): number | null {
  const by = (delta: number) => {
    const next = index + delta;
    return next >= 0 && next < count ? next : index;
  };
  switch (key) {
    case "ArrowRight":
      return columns !== undefined && index % columns === columns - 1 ? index : by(1);
    case "ArrowLeft":
      return columns !== undefined && index % columns === 0 ? index : by(-1);
    case "ArrowDown":
      return by(columns ?? 1);
    case "ArrowUp":
      return by(-(columns ?? 1));
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return null;
  }
}
