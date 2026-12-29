// Keyboard and screen-reader behaviour shared by the site and the GUI app. Framework-agnostic:
// a React app passes `onTablistKeyDown` as `onKeyDown` and hands `selectedOptionStore` to
// `useSyncExternalStore`.

/** The part of a DOM or React keyboard event that {@link onTablistKeyDown} needs. */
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
 * The `tabindex` of one tab. Only one tab of a tablist is in the page's Tab order, so Tab moves
 * past the tablist in one step and the arrow keys move within it.
 */
export function rovingTabIndex(isTabStop: boolean): 0 | -1 {
  return isTabStop ? 0 : -1;
}

/**
 * The WAI-ARIA tabs keys for a horizontal `role="tablist"`: Left and Right move to the previous
 * and next enabled tab and wrap, Home and End go to the first and last. The tab that gets the
 * focus is also activated by a click, so a widget needs no second selection path. Attach it to
 * the tablist; the tabs are focusable `role="tab"` elements inside it.
 */
export function onTablistKeyDown(event: TablistKeyEvent): void {
  // Alt+Left is the browser's Back; leave every modified arrow to the browser.
  if (event.altKey || event.ctrlKey || event.metaKey) return;
  const tabs = Array.from(
    event.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]'),
  ).filter((tab) => !tab.matches(':disabled, [aria-disabled="true"]'));
  const current = tabs.indexOf(event.target as HTMLElement);
  if (current === -1 || tabs.length < 2) return;

  let next: number;
  switch (event.key) {
    case "ArrowRight":
      next = (current + 1) % tabs.length;
      break;
    case "ArrowLeft":
      next = (current - 1 + tabs.length) % tabs.length;
      break;
    case "Home":
      next = 0;
      break;
    case "End":
      next = tabs.length - 1;
      break;
    default:
      return;
  }
  event.preventDefault();
  tabs[next].focus();
  tabs[next].click();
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
