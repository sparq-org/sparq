# sparq-forms-wasm

The web workbench loads this unpublished WebAssembly bundle when it first derives
a form. It uses the same `sparq_forms::host` code as the desktop commands.

## 🚀 Quickstart

Run `npm run build:forms-wasm` in `js/` to generate `pkg/`.

```js
import init, { FormWorkspace } from "./pkg/sparq_forms_wasm.js";

await init();
const workspace = new FormWorkspace('<urn:alice> <urn:name> "Alice" .', "turtle");
try {
  const focus = "urn:alice";
  const form = { mode: "edit", validate: true, blank_nodes: "source" };
  const shapes = `
    @prefix sh: <http://www.w3.org/ns/shacl#> .
    <urn:S> a sh:NodeShape ; sh:targetNode <urn:alice> ;
      sh:property [ sh:path <urn:name> ; sh:minCount 1 ] .`;
  const before = JSON.parse(workspace.deriveForm(focus, JSON.stringify(form), shapes));
  const edited = structuredClone(before);
  edited.groups[0].fields[0].values[0].term.value = "Alicia";
  const review = JSON.parse(workspace.reviewForm(JSON.stringify({
    focus, form, shapes, format: "turtle", edit: { before, edited }, options: { guard: true }
  })));
  console.log(review.refusals, review.guard, review.update);
} finally {
  workspace.free();
}
```

## ✨ Features

- `new FormWorkspace(data, format)` checks and parses the dataset once.
- `deriveForm(focus, optionsJson, shapes?)` returns a serialized `FormDescription`.
  Supply shapes in the constructor's syntax or omit them to use the data graph.
- `reviewForm(requestJson)` accepts a `ReviewRequest`. It uses the held data unless
  the request supplies its own. Request documents use `format` (default N-Quads).
  Omitted shapes use the request's data graph. Each review leaves the snapshot
  unchanged. Check refusals and guard results before applying an update to the
  original store, then replace the workspace when the store changes.

## 📚 Learn more

[Form options, edits and validation](../../skills/shacl-forms/SKILL.md) ·
[Web and desktop workbench](../../gui/README.md)

## License

[MIT](../../LICENSE).
