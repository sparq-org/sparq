// Keyboard and screen-reader behaviour shared by the site and the GUI app. Framework-agnostic:
// a React app passes one of the key handlers as `onKeyDown` and hands `selectedOptionStore` to
// `useSyncExternalStore`.

/** The part of a DOM or React keyboard event that the key handlers need. */
export interface TablistKeyEvent {
  readonly key: string;
  readonly altKey: boolean;
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly currentTarget: Element;
  readonly target: EventTarget | null;
  preventDefault(): void;
}

/**
 * The `tabindex` of one tab or radio option. Only one of them is in the page's Tab order, so Tab
 * moves past the widget in one step and the arrow keys move within it.
 */
export function rovingTabIndex(isTabStop: boolean): 0 | -1 {
  return isTabStop ? 0 : -1;
}

/**
 * Moves the focus to another enabled element of `role` in the widget, and clicks it. A widget
 * then needs no second selection path. Home and End go to the first and last one, `forward` and
 * `back` to the next and previous one, and they wrap.
 */
function moveWithin(
  event: TablistKeyEvent,
  role: "tab" | "radio",
  forward: readonly string[],
  back: readonly string[],
): void {
  // Alt+Left is the browser's Back; leave every modified arrow to the browser.
  if (event.altKey || event.ctrlKey || event.metaKey) return;
  const items = Array.from(
    event.currentTarget.querySelectorAll<HTMLElement>(`[role="${role}"]`),
  ).filter((item) => !item.matches(':disabled, [aria-disabled="true"]'));
  const current = items.indexOf(event.target as HTMLElement);
  if (current === -1 || items.length < 2) return;

  let next: number;
  if (forward.includes(event.key)) next = (current + 1) % items.length;
  else if (back.includes(event.key)) next = (current - 1 + items.length) % items.length;
  else if (event.key === "Home") next = 0;
  else if (event.key === "End") next = items.length - 1;
  else return;
  event.preventDefault();
  items[next].focus();
  items[next].click();
}

/**
 * The WAI-ARIA tabs keys for a horizontal `role="tablist"`: Left, Right, Home and End. Attach it
 * to the tablist; the tabs are focusable `role="tab"` elements inside it.
 */
export function onTablistKeyDown(event: TablistKeyEvent): void {
  moveWithin(event, "tab", ["ArrowRight"], ["ArrowLeft"]);
}

/**
 * The WAI-ARIA keys for a `role="radiogroup"` of buttons: Right and Down, Left and Up, and also
 * Home and End. Attach it to the group; the options are focusable `role="radio"` elements inside
 * it. A native `<input type="radio">` needs none of this.
 */
export function onRadioGroupKeyDown(event: TablistKeyEvent): void {
  moveWithin(event, "radio", ["ArrowRight", "ArrowDown"], ["ArrowLeft", "ArrowUp"]);
}

/**
 * The id of the selected option in a listbox, as an external store.
 *
 * cmdk sets `aria-activedescendant` on its input only when an arrow key moves the selection. The
 * option it selects when the palette opens, or after typing, is highlighted but not announced.
 * Reading the selection from the rendered list covers every way in which it can change.
 */
export function selectedOptionStore(list: Element | null): {
  subscribe: (onChange: () => void) => () => void;
  getSnapshot: () => string | undefined;
} {
  return {
    subscribe(onChange) {
      if (!list) return () => {};
      const observer = new MutationObserver(onChange);
      observer.observe(list, {
        subtree: true,
        childList: true,
        attributeFilter: ["aria-selected"],
      });
      return () => observer.disconnect();
    },
    getSnapshot: () =>
      list?.querySelector('[role="option"][aria-selected="true"]')?.id || undefined,
  };
}
