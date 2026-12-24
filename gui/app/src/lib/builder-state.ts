// (#2700) The builder's state between edits: the model, the query text when the user has typed
// their own, and undo.
//
// There is one source at a time. While `text` is null the canvas is it and the text is
// generated. Typing makes the text the source: when it can be read the canvas follows it, and
// when it cannot the canvas is frozen at the last query it could show. Either way the typed
// text is kept as typed until an edit on the canvas replaces it, which undo reverses.

import { parseDraft, type BuilderContent } from "./builder-draft.js";
import { emptyModel, type BuilderModel } from "./builder-model.js";
import { parseQuery } from "./builder-parse.js";

export interface BuilderState extends BuilderContent {
  /** Why `text` cannot be shown on the canvas; null when the canvas shows this query. */
  unshown: string | null;
  /** `text` has comments, which an edit on the canvas would drop. */
  comments: boolean;
  /** The workspace holds a draft this version cannot read. It is kept until the first change. */
  unreadable: boolean;
  /** The user has changed something since the draft was loaded, so it is to be saved. */
  changed: boolean;
  past: BuilderContent[];
  future: BuilderContent[];
  /** What the last change was. Changes in a row with the same tag undo together. */
  tag: string | null;
}

export type BuilderAction =
  | { type: "edit"; change: (model: BuilderModel) => BuilderModel; tag?: string }
  /** An edit the query does not depend on, so the typed text stays. */
  | { type: "arrange"; change: (model: BuilderModel) => BuilderModel; tag?: string }
  | { type: "text"; text: string; tag?: string }
  /** Give up the typed text and show what the canvas says. */
  | { type: "use-canvas" }
  | { type: "undo" }
  | { type: "redo" }
  | { type: "load"; draft: string | undefined };

const HISTORY = 100;

function show({ model, text }: BuilderContent): BuilderContent & Pick<BuilderState, "unshown" | "comments"> {
  if (text === null) return { model, text, unshown: null, comments: false };
  const parsed = parseQuery(text, model);
  return parsed.ok
    ? { model: parsed.model, text, unshown: null, comments: parsed.comments }
    : { model, text, unshown: parsed.reason, comments: false };
}

const contentOf = ({ model, text }: BuilderContent): BuilderContent => ({ model, text });

function change(state: BuilderState, content: BuilderContent, tag: string | null = null): BuilderState {
  const joins = tag !== null && tag === state.tag;
  const past = joins ? state.past : [...state.past, contentOf(state)].slice(-HISTORY);
  return { ...state, ...show(content), past, future: [], tag, unreadable: false, changed: true };
}

export function initialState(draft?: string): BuilderState {
  const stored = parseDraft(draft);
  return {
    ...show(stored ?? { model: emptyModel(), text: null }),
    unreadable: stored === null,
    changed: false,
    past: [],
    future: [],
    tag: null,
  };
}

export function reduceBuilder(state: BuilderState, action: BuilderAction): BuilderState {
  switch (action.type) {
    case "edit":
    case "arrange": {
      // The canvas does not show this query, so an edit to it would silently replace the text.
      if (state.unshown !== null) return state;
      const model = action.change(state.model);
      if (model === state.model) return state;
      return change(state, { model, text: action.type === "arrange" ? state.text : null }, action.tag);
    }
    case "text":
      if (action.text === state.text) return state;
      return change(state, { model: state.model, text: action.text }, action.tag);
    case "use-canvas":
      return state.text === null ? state : change(state, { model: state.model, text: null });
    case "undo": {
      const last = state.past.at(-1);
      if (!last) return state;
      const past = state.past.slice(0, -1);
      return { ...state, ...show(last), past, future: [contentOf(state), ...state.future], tag: null, changed: true };
    }
    case "redo": {
      const [next, ...future] = state.future;
      if (!next) return state;
      return { ...state, ...show(next), past: [...state.past, contentOf(state)], future, tag: null, changed: true };
    }
    case "load":
      return initialState(action.draft);
  }
}
