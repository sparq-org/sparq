// [GPT-5.6] sq-3eukz — one deterministic FormDescription factory for the mocked Tauri
// `derive_form` command, echoing focus/mode/shape so re-derivation assertions are non-vacuous.
//
// [OPUS-5] sq-q4apb (#2644): the companion `wasmFormsMockScript` — a structural `deriveForm`
// installed on `Object.prototype` — is DELETED. js `build:wasm` now enables the opt-in `forms`
// cargo feature, so the served bundle defines a real `Store.prototype.deriveForm` that shadows
// any `Object.prototype` stand-in; the mock could no longer be reached, and the hosted-web
// journeys (specs/forms-tool.web.spec.ts) now drive the real derivation instead.

// `review_form` is mocked for the one rule this form has, a name of at least two characters.
// Its update is real SPARQL, which the in-tab engine runs, so a commit really changes the
// workspace. The host's own behaviour is covered by the Rust tests and the web journeys.

export const formsMockPrelude = `
  function formsMockName(dataset, focus) {
    var found = String(dataset || "").split("\\n").map(function (line) {
      var head = "<" + focus + "> <http://example.org/name> ";
      return line.indexOf(head) === 0 ? /^"([^"]*)"/.exec(line.slice(head.length)) : null;
    }).filter(Boolean)[0];
    return found ? found[1] : null;
  }
  function formsMockReview(request) {
    var NAME = "http://example.org/name";
    var term = function (name) { return { kind: "literal", value: name }; };
    var names = function (form) {
      return form.groups[0].fields[0].values.map(function (value) { return value.term.value; });
    };
    var before = request.edit.before;
    var stored = names(before);
    var patch = request.edit.patch || { added: [], removed: [] };
    var edited = names(request.edit.edited || before)
      .filter(function (name) {
        return !patch.removed.some(function (triple) { return triple.object.value === name; });
      })
      .concat(patch.added.map(function (triple) { return triple.object.value; }));
    var triple = function (name) {
      return { subject: before.focus, predicate: NAME, object: term(name) };
    };
    var changes = {
      added: edited.filter(function (name) { return stored.indexOf(name) < 0; }).map(triple),
      removed: stored.filter(function (name) { return edited.indexOf(name) < 0; }).map(triple)
    };
    var short = edited.filter(function (name) { return name.length < 2; });
    var description = JSON.parse(JSON.stringify(before));
    var field = description.groups[0].fields[0];
    var sent = (request.edit.edited || before).groups[0].fields[0].values;
    field.values = edited.map(function (name) {
      return sent.filter(function (value) { return value.term.value === name; })[0] ||
        { term: term(name) };
    });
    field.validation = short.map(function (name) {
      return {
        source_component: "http://www.w3.org/ns/shacl#MinLengthConstraintComponent",
        message: "The name is too short",
        value: term(name),
        severity: "http://www.w3.org/ns/shacl#Violation",
        suggestions: [{
          kind: "sparql-update",
          message: "Use the stored name",
          changes: { added: stored.map(triple), removed: [triple(name)] }
        }]
      };
    });
    var rows = function (list) {
      return list.map(function (item) {
        return "<" + item.subject.value + "> <" + NAME + "> " + JSON.stringify(item.object.value) + " .";
      }).join(" ");
    };
    var dirty = changes.added.length + changes.removed.length > 0;
    return JSON.stringify({
      description: description,
      changes: changes,
      outside: { added: [], removed: [] },
      update: dirty
        ? "DELETE { " + rows(changes.removed) + " } INSERT { " + rows(changes.added) + " } WHERE {}"
        : undefined,
      guard: request.options && request.options.guard ? {
        passes: short.length === 0,
        new: short.map(function (name) {
          return {
            focus: before.focus,
            value: term(name),
            source_shape: { kind: "iri", value: "http://example.org/NameShape" },
            source_component: "http://www.w3.org/ns/shacl#MinLengthConstraintComponent",
            severity: "http://www.w3.org/ns/shacl#Violation",
            message: "The name is too short"
          };
        }),
        remaining: 0,
        resolved: 0
      } : undefined
    });
  }
  function formsMockDescription(focus, mode, selectedShape, dataset) {
    var EX = "http://example.org/";
    var DASH = "http://datashapes.org/dash#";
    var shape = selectedShape || EX + "PersonShape";
    var local = String(focus || "").split(/[\\/#]/).filter(Boolean).pop() || "resource";
    var label = local.charAt(0).toUpperCase() + local.slice(1);
    var source = {
      focus: { kind: "iri", value: EX + "claim" },
      mode: mode,
      shapes: [],
      groups: [{
        kind: "default",
        fields: [{
          path: "<" + EX + "source>",
          label: "Source",
          multi: false,
          editable: mode === "edit",
          widget: { editor: DASH + "TextFieldEditor", viewer: DASH + "LiteralViewer" },
          values: [{ term: { kind: "literal", value: "HR" } }],
          constraints: {}
        }]
      }]
    };
    return JSON.stringify({
      focus: { kind: "iri", value: focus },
      label: label + " (label)",
      mode: mode,
      shapes: [
        { shape: { kind: "iri", value: EX + "PersonShape" }, label: "Person", via: "target-class" },
        { shape: { kind: "iri", value: EX + "AuditableShape" }, label: "Auditable", via: "applicable-to-class" }
      ],
      shape: { kind: "iri", value: shape },
      groups: [{
        kind: "declared",
        label: "Workspace profile",
        fields: [{
          path: "<" + EX + "name>",
          label: "Workspace name",
          multi: false,
          editable: mode === "edit",
          widget: {
            editor: mode === "edit" ? DASH + "TextFieldEditor" : undefined,
            viewer: DASH + "LiteralViewer"
          },
          values: [{
            term: { kind: "literal", value: formsMockName(dataset, focus) || label },
            annotations: [source]
          }],
          annotation_shape: { kind: "iri", value: EX + "SourceShape" },
          computed: { values: [{ term: { kind: "literal", value: label.charAt(0) } }] },
          constraints: {}
        }]
      }]
    });
  }
`;
