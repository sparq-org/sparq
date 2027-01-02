// [GPT-5.6] sq-3eukz — focused host-routing tests for workspace-derived Forms descriptions.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createFormCache } from "./forms-wasm.js";

import {
  deriveFormWith,
  FormsBridgeUnavailableError,
  formOptions,
  formWorkspaceSnapshot,
  type DeriveFormRequest,
  reviewFormWith,
  type FormHostAdapters,
  type ReviewFormRequest,
} from "./forms-bridge.js";

const DATASET =
  '<http://example.org/alice> <http://example.org/name> "Alice" .';
const FOCUS = { kind: "iri", value: "http://example.org/alice" } as const;
const SHAPE = { kind: "iri", value: "http://example.org/PersonShape" } as const;
const REQUEST: DeriveFormRequest = {
  data: DATASET,
  shapes: DATASET,
  focus: FOCUS,
  mode: "edit",
  format: "nquads",
};

test("Forms skips the workspace snapshot without a selection or before readiness", () => {
  let calls = 0;
  const snapshotStore = () => { calls += 1; return DATASET; };
  assert.deepEqual(formWorkspaceSnapshot(true, null, snapshotStore), {
    snapshot: null, error: null,
  });
  assert.equal(calls, 0);
  assert.deepEqual(formWorkspaceSnapshot(false, FOCUS, snapshotStore), {
    snapshot: null, error: null,
  });
  assert.equal(calls, 0);
  assert.deepEqual(formWorkspaceSnapshot(true, FOCUS, snapshotStore), {
    snapshot: DATASET, error: null,
  });
  assert.equal(calls, 1);
});

test("Forms captures snapshot errors for a selected focus", () => {
  assert.deepEqual(formWorkspaceSnapshot(true, FOCUS, () => { throw new Error("store failed"); }), {
    snapshot: null, error: "store failed",
  });
  assert.deepEqual(formWorkspaceSnapshot(true, FOCUS, () => { throw "store failed"; }), {
    snapshot: null, error: "store failed",
  });
  assert.deepEqual(formWorkspaceSnapshot(true, FOCUS, () => null), {
    snapshot: null, error: null,
  });
});

function response(mode = "edit", shape = SHAPE.value): string {
  return JSON.stringify({
    focus: FOCUS,
    mode,
    shapes: [{ shape: SHAPE, label: "Person", via: "target-class" }],
    shape: { kind: "iri", value: shape },
    groups: [
      {
        kind: "declared",
        label: "Profile",
        fields: [
          {
            path: "<http://example.org/name>",
            label: "Workspace name",
            multi: false,
            editable: mode === "edit",
            widget: { editor: "http://datashapes.org/dash#TextFieldEditor" },
            values: [{ term: { kind: "literal", value: "Alice" } }],
            constraints: {},
          },
        ],
      },
    ],
  });
}

// The form has to come back with an edit, so every derivation asks for the graph's own labels.
const EDIT_OPTIONS = { mode: "edit", validate: true, blank_nodes: "source" };
const VIEW_OPTIONS = { ...EDIT_OPTIONS, mode: "view", shape: SHAPE.value };

test("formOptions are the host's snake_case options", () => {
  assert.deepEqual(formOptions(REQUEST), EDIT_OPTIONS);
  assert.deepEqual(formOptions({ mode: "view", shape: SHAPE }), VIEW_OPTIONS);
});

test("desktop focus/mode/shape request invokes only Tauri with the expected workspace args", async () => {
  let desktopArgs: Parameters<FormHostAdapters["desktopDerive"]>[0] | undefined;
  let webCalls = 0;
  const result = await deriveFormWith(
    { ...REQUEST, mode: "view", shape: SHAPE },
    {
      desktopAvailable: true,
      desktopDerive: async (args) => {
        desktopArgs = args;
        return response("view");
      },
      webDerive: () => {
        webCalls += 1;
        return response();
      },
    },
  );

  assert.deepEqual(desktopArgs, {
    dataset: DATASET,
    shapes: DATASET,
    format: "nquads",
    focus: FOCUS.value,
    options: VIEW_OPTIONS,
  });
  assert.equal(webCalls, 0);
  assert.equal(result.source, "desktop");
  assert.equal(result.description.groups[0]?.fields[0]?.label, "Workspace name");
});

test("desktop and web adapter fixtures parse to equivalent FormDescription content", async () => {
  const json = response();
  const common = {
    desktopDerive: async () => json,
    webDerive: () => json,
  };
  const desktop = await deriveFormWith(REQUEST, { ...common, desktopAvailable: true });
  const web = await deriveFormWith(REQUEST, { ...common, desktopAvailable: false });

  assert.deepEqual(desktop.description, web.description);
  assert.equal(web.description.focus.value, FOCUS.value);
  assert.equal(web.description.groups[0]?.fields[0]?.values[0]?.term.value, "Alice");
});

test("web mode/shape request invokes deriveForm with data, shapes, focus, format, options", async () => {
  let webArgs: unknown[] | undefined;
  await deriveFormWith(
    { ...REQUEST, mode: "view", shape: SHAPE },
    {
      desktopAvailable: false,
      desktopDerive: async () => null,
      webDerive: (...args) => {
        webArgs = args;
        return response("view");
      },
    },
  );

  const options = webArgs?.pop();
  assert.deepEqual(JSON.parse(String(options)), VIEW_OPTIONS);
  assert.deepEqual(webArgs, [DATASET, DATASET, FOCUS.value, "nquads"]);
});

test("an absent web bridge is explicit and never supplies demo content", async () => {
  await assert.rejects(
    () =>
      deriveFormWith(REQUEST, {
        desktopAvailable: false,
        desktopDerive: async () => null,
        webDerive: () => null,
      }),
    FormsBridgeUnavailableError,
  );
});

const REVIEW = JSON.stringify({
  description: JSON.parse(response()),
  changes: { added: [], removed: [] },
  outside: { added: [], removed: [] },
});
const REVIEW_REQUEST: ReviewFormRequest = {
  data: DATASET,
  focus: FOCUS,
  patch: { added: [], removed: [] },
  options: { guard: true },
};

test("a review goes to one host, and only the desktop one is sent the workspace", async () => {
  const sent: Record<string, Record<string, unknown>> = {};
  const review = (desktopAvailable: boolean) => reviewFormWith(REVIEW_REQUEST, {
    desktopAvailable,
    desktopReview: async (json) => {
      sent.desktop = JSON.parse(json);
      return REVIEW;
    },
    webReview: (json) => {
      sent.web = JSON.parse(json);
      return REVIEW;
    },
  });
  await review(true);
  assert.equal(sent.web, undefined);
  const { data, format, ...common } = sent.desktop;
  assert.deepEqual([data, format], [DATASET, "nquads"]);
  await review(false);
  assert.deepEqual(sent.web, common);
  assert.deepEqual(common, {
    focus: FOCUS.value,
    form: EDIT_OPTIONS,
    edit: { patch: { added: [], removed: [] } },
    options: { guard: true },
  });
});

test("a missing review bridge and a malformed review are errors", async () => {
  const review = (json: string | null) => reviewFormWith(REVIEW_REQUEST, {
    desktopAvailable: false,
    desktopReview: async () => null,
    webReview: () => json,
  });
  await assert.rejects(() => review(null), FormsBridgeUnavailableError);
  await assert.rejects(() => review('{"description":{}}'), /Review\.description/);
  await assert.rejects(
    () => review(REVIEW.replace('"added":[]', '"added":[{}]')),
    /Review\.changes\.added\[0\]/,
  );
});

function fixture() {
  const parsed: string[] = [];
  const freed: string[] = [];
  class Workspace {
    data: string;
    constructor(data: string) {
      parsed.push(data);
      this.data = data;
    }
    deriveForm(focus: string, options: string, shapes?: string) {
      assert.equal(shapes, undefined);
      assert.deepEqual(JSON.parse(options), EDIT_OPTIONS);
      return focus;
    }
    reviewForm(request: string) { return this.data + request; }
    free() { freed.push(this.data); }
  }
  return { parsed, freed, Workspace };
}

function derive(cache: ReturnType<typeof createFormCache>, data: string, focus = "urn:a") {
  return cache.derive(data, data, focus, "nquads", JSON.stringify(EDIT_OPTIONS));
}

test("each snapshot is parsed once across focus changes and reviews", async () => {
  const { parsed, Workspace } = fixture();
  const cache = createFormCache(async () => Workspace);
  await derive(cache, "first");
  assert.equal(await derive(cache, "first", "urn:b"), "urn:b");
  assert.equal(cache.review("edit", "first"), "firstedit");
  assert.equal(cache.review("again", "first"), "firstagain");
  await derive(cache, "second");
  assert.deepEqual(parsed, ["first", "second"]);
  assert.throws(() => cache.review("late", "first"), /workspace changed/);
});

test("replacing a snapshot frees the previous workspace and closing frees the last", async () => {
  const { freed, Workspace } = fixture();
  const cache = createFormCache(async () => Workspace);
  await derive(cache, "first");
  await derive(cache, "second");
  assert.deepEqual(freed, ["first"]);
  cache.free();
  assert.deepEqual(freed, ["first", "second"]);
});

test("a review that arrives after closing leaves no workspace open", async () => {
  const { parsed, freed, Workspace } = fixture();
  let finish!: () => void;
  const loading = new Promise<void>((resolve) => { finish = resolve; });
  const cache = createFormCache(async () => {
    await loading;
    return Workspace;
  });
  // Closed before the bundle has loaded, and again after that.
  const early = derive(cache, "first");
  cache.free();
  finish();
  await assert.rejects(early, /superseded/);
  await assert.rejects(async () => cache.review("late", "first"), /closed/);
  await derive(cache, "first");
  cache.free();
  await assert.rejects(async () => cache.review("late", "first"), /closed/);
  assert.deepEqual(parsed, ["first"]);
  assert.deepEqual(freed, parsed);
  // Another selection opens it again.
  await derive(cache, "second");
  assert.equal(cache.review("edit", "second"), "secondedit");
  cache.free();
  assert.deepEqual(freed, parsed);
});

test("loading is lazy and a failed load can be retried", async () => {
  const { Workspace } = fixture();
  let attempts = 0;
  const cache = createFormCache(async () => {
    if (++attempts === 1) throw new Error("offline");
    return Workspace;
  });
  assert.equal(attempts, 0);
  await assert.rejects(derive(cache, "first"), /offline/);
  assert.equal(await derive(cache, "first"), "urn:a");
  assert.equal(attempts, 2);
});

test("a slow load drops superseded focus and workspace requests", async () => {
  const { parsed, Workspace } = fixture();
  let finish!: () => void;
  const loading = new Promise<void>((resolve) => { finish = resolve; });
  const cache = createFormCache(async () => {
    await loading;
    return Workspace;
  });
  const old = derive(cache, "old");
  const earlier = derive(cache, "new");
  const latest = derive(cache, "new", "urn:b");
  finish();
  await Promise.all([
    assert.rejects(old, /superseded/),
    assert.rejects(earlier, /superseded/),
    latest.then((focus) => assert.equal(focus, "urn:b")),
  ]);
  assert.deepEqual(parsed, ["new"]);
});

test("a failed free releases the snapshot and reloads the module", async () => {
  const { Workspace } = fixture();
  let loads = 0;
  class Broken extends Workspace {
    free() { throw new Error("free failed"); }
  }
  const cache = createFormCache(async () => ++loads === 1 ? Broken : Workspace);
  await derive(cache, "first");
  assert.equal(await derive(cache, "second"), "urn:a");
  assert.equal(loads, 2);
  cache.free();
});

test("a wasm trap invalidates both the workspace and its module", async () => {
  const { Workspace } = fixture();
  for (const step of ["constructor", "derive", "review", "free"]) {
    let loads = 0;
    const trap = (at: string) => {
      if (step === at) throw new WebAssembly.RuntimeError("trap");
    };
    class Broken extends Workspace {
      constructor(data: string) { super(data); trap("constructor"); }
      deriveForm() { trap("derive"); return ""; }
      reviewForm() { trap("review"); return ""; }
      free() { trap("free"); }
    }
    const cache = createFormCache(async () => ++loads === 1 ? Broken : Workspace);
    if (step === "review" || step === "free") {
      await derive(cache, "first");
      if (step === "review") assert.throws(() => cache.review("", "first"), /trap/);
      else cache.free();
    } else {
      await assert.rejects(derive(cache, "first"), /trap/);
    }
    assert.equal(await derive(cache, "first"), "urn:a", step);
    assert.equal(loads, 2);
  }
});

test("a review after a trap rebuilds the same snapshot without another derive", async () => {
  const { parsed, Workspace } = fixture();
  let loads = 0;
  const cache = createFormCache(async () => {
    const first = ++loads === 1;
    return class extends Workspace {
      reviewForm(request: string) {
        if (first) throw new WebAssembly.RuntimeError("trap");
        return super.reviewForm(request);
      }
    };
  });
  await derive(cache, "first");
  await assert.rejects(async () => cache.review("edit", "first"), /trap/);
  assert.equal(await cache.review("next", "first"), "firstnext");
  assert.deepEqual(parsed, ["first", "first"]);
  assert.equal(loads, 2);
});

test("a late review cannot replace a newer snapshot while it opens", async () => {
  const { parsed, Workspace } = fixture();
  const cache = createFormCache(async () => Workspace);
  await derive(cache, "first");
  const next = derive(cache, "second");
  const late = async () => cache.review("edit", "first");
  await Promise.all([assert.rejects(late, /workspace changed/), next]);
  assert.deepEqual(parsed, ["first", "second"]);
  assert.equal(cache.review("edit", "second"), "secondedit");
  cache.free();
});

test("an early review cannot cancel a pending derivation of the same snapshot", async () => {
  const { Workspace, parsed } = fixture();
  const cache = createFormCache(async () => Workspace);
  const next = derive(cache, "first");
  const early = async () => cache.review("edit", "first");
  await Promise.all([assert.rejects(early, /opening/), next]);
  assert.equal(cache.review("edit", "first"), "firstedit");
  assert.deepEqual(parsed, ["first"]);
  cache.free();
});

test("blank focus and shape labels reach derivation and review with their prefix", async () => {
  const focus = { kind: "bnode" as const, value: "item" };
  const shape = { kind: "bnode" as const, value: "shape" };
  await deriveFormWith({ ...REQUEST, focus, shape }, {
    desktopAvailable: false,
    desktopDerive: async () => assert.fail("unexpected desktop call"),
    webDerive: (_data, _shapes, node, _format, options) => {
      assert.equal(node, "_:item");
      assert.equal(JSON.parse(options).shape, "_:shape");
      return response();
    },
  });
  await reviewFormWith({ ...REVIEW_REQUEST, focus, shape }, {
    desktopAvailable: true,
    desktopReview: async (input) => {
      const request = JSON.parse(input);
      assert.equal(request.focus, "_:item");
      assert.equal(request.form.shape, "_:shape");
      return REVIEW;
    },
    webReview: () => assert.fail("unexpected web call"),
  });
});
