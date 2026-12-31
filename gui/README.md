# sparq GUI — operational workbench (Tauri 2 desktop + hosted web)

A cross-platform **operational workbench** for the sparq RDF + SPARQL engine, per the design
record [`research/gui-design.md`](../research/gui-design.md) §A (beads `sq-ixc3.8` / `sq-ixc3.9`,
epic `sq-ixc3`). It is a **DISTINCT app, not the marketing site in a window**: a dense IDE-style
workbench (left rail · thin top bar · IDE tab strip · status bar) over a live engine, where the
showcase capabilities are TOOLS you run, not pages that describe them.

> **Foundation shell.** The distinct frontend + app shell stands up a working Query tool over the
> live in-tab engine, the Cmd-K palette (`sq-ixc3.10`), the multi-view query workbench
> (`sq-ixc3.12`), surfaces-as-tools (`sq-ixc3.11`), and the **Import drawer** (`sq-ixc3.13` — real
> disk/URL/paste ingest via the native loader); the remaining TOOLS open as honest stubs the later
> phases fill. The full per-platform desktop `cargo tauri build`
> needs the webview **system libraries** (webkit2gtk on Linux, WebView2 on Windows, WKWebView on
> macOS) validated in CI ([`.github/workflows/gui.yml`](../.github/workflows/gui.yml)), not
> necessarily on every dev box.

## Two builds, one frontend

The operational frontend (`gui/app/`) static-exports (`output: export`, backend-free) for BOTH
targets, selected by the single `NEXT_PUBLIC_BASE_PATH` switch (the same switch the site + the
`@sparq/client` wasm loader key off, kept in lockstep):

| Target | Command (`gui/app`) | `basePath` | Where it runs |
|---|---|---|---|
| **Tauri desktop** | `npm run build:tauri` | `""` (root-relative) | embedded in the desktop webview (serves from the `tauri://` root) |
| **Hosted "Try the GUI live" web** | `npm run build:web` | `/sparq/app` (default; overridable) | a static page hosted at the site's **App** destination so the live-GUI link has a real target (beads `sq-wt4s3` + `sq-vnd0i`; `/try` stays the lightweight REPL) |

The desktop bundle is wired via `gui/src-tauri/tauri.conf.json` — `frontendDist: "../app/out"`
and `beforeBuildCommand: cd ../app && npm run build:tauri`. **`frontendDist` is no longer
`site/out`** (the core of `sq-ixc3.8`): the GUI never embeds the marketing site.

Desktop releases set `SPARQ_REQUIRE_ALL_BUNDLES=1` for `build:tauri` so missing
tool bundles fail the build. Local builds warn and omit missing tools by default.

## Forms

For the hosted web build, run `npm run build:wasm` and `npm run build:forms-wasm`
in `js/` before `npm run build:web` in `gui/app/`. The browser loads the
[forms bundle](../crates/sparq-forms-wasm/README.md) when it first derives a form.
Use **Retry form** after a failed download. Derivation and edit review share one
parsed N-Quads snapshot until the workspace changes.

Desktop uses the Tauri `derive_form` and `review_form` commands (enable the
`forms` feature in `gui/src-tauri`). Both hosts commit through the workbench's
usual update path, which checks that the store epoch still matches the draft.

## Why Tauri 2

The design weighed Tauri 2 vs egui/iced vs Electron/PWA and chose **Tauri 2** because it (1)
reuses the existing React/Tailwind stack + the WASM engine client, (2) unlocks the **full native
engine** on desktop (rayon, mmap, `save`/`open`, no ~2 GiB tab ceiling) via a direct Rust link,
(3) closes the static-site live-backend gap, and (4) is the only credible mobile path here. See
`research/gui-design.md` §1 for the full comparison and honest caveats.

## Layout

```
gui/
  README.md
  app/                  # NEW: the DISTINCT operational frontend (Next.js, static-exported)
    next.config.ts      #   env-switched basePath: build:tauri (root) / build:web (sub-path)
    src/
      app/              #   single route — the workbench shell (no /about, /benchmarks, …)
      components/
        workbench/      #   the shell: left-rail · top-bar · tab-strip · status-bar +
                        #     query-workbench (the working Query tool) + tool-stub (honest stubs)
        ui/             #   reused design-system primitives (button, badge) — sibling of the site
      data/tools.ts     #   the TOOLS taxonomy (each a VERB with an honesty-tier dot)
      lib/engine-context.tsx  # the ONE live wasm store + measured-latency query path
  e2e/                  # tauri-driver (WebDriver) e2e — launches the shell, runs a query, asserts
  src-tauri/
    Cargo.toml          # standalone crate root (own [workspace]); links sparq-engine + sparq-core
    tauri.conf.json     # window + bundle + frontendDist (= ../app/out)
    build.rs            # tauri_build::build()
    capabilities/       # least-privilege window capability (core + dialog:open)
    src/
      main.rs           # desktop binary -> sparq_gui_lib::run()
      lib.rs            # Tauri builder: manages EngineState, registers the command handlers
      engine.rs         # the DIRECT native engine link: load/query/.../ask + the Import drawer's
                        #   native loader (load_path/load_text: compressed + native-only HDT)
```

## The app shell (sq-ixc3.9)

`gui/app/src/components/workbench/` is the operational shell from `gui-design.md` §A.2:

- **Left rail** (`w-56`): a workspace switcher (the persistent model is `sq-atb0`; foundation =
  default), a **datasets tree of the live store** (default + named graphs with per-graph counts)
  with an **Imports** subgroup (the active workspace's `WorkspaceSourceMeta` — file + re-fetchable
  URL sources) and a working `+ Import` entry point (opens the Import drawer), and the **TOOLS**
  list — each a VERB opened as a tab with an honesty-tier dot, never a page describing the feature.
- **Top bar** (`h-10`): a LOCAL⇄ENDPOINT target switch, the store size, a ⌘K hint, a theme toggle,
  and an engine status LED.
- **IDE tab strip** + a full-bleed work area (default = Query).
- **Status bar** (`h-7`): the **measured `performance.now()` latency** of the last run, the row
  count, the target, the persistence backend, the live store size, an unintrusive ingest meter
  (`sq-vw3ax`, #820), and a **disk gauge**. The disk gauge shows the **OS-reported** on-disk size
  of the app-data `workspaces/` dir in the desktop shell (a recursive native `stat()` via the
  `disk_usage` command, `sq-cno90`) and falls back to the **snapshot-bytes estimate** on the web
  target — always labelled which of the two it is (`disk` vs `≈disk`), never a fabricated figure.
  While the Streaming tool feeds workspace updates to a registered query, a **stream chip** shows
  how much it has read and can stop it.

The **Streaming tool**'s registered query belongs to the workspace, not to the tab
(`lib/rsp-session.ts`, held by `lib/stream-store.ts`): it keeps consuming after its tab is closed,
until it is stopped, another workspace is opened, or the page is closed. Every workspace update is
one tick. Large updates are pushed in slices that let the browser work in between, and updates
that arrive meanwhile wait their turn in order.

## Credentials

Open **Credentials** in any workspace, or choose **Credentials workspace** in the
switcher to start there each time you open that workspace. All tools stay available.
**Load sample credentials** adds two invented examples to the current store.

Use **Import** to open, drop, paste or load a credential by URL. Choose JSON-LD
when pasting JSON. The browser and desktop use the same [offline contexts](app/src/lib/contexts/)
for credentials v1 and v2, DID v1, Data Integrity v1 and v2, and Multikey v1.
Both hosts accept only those six context URLs. Fetching other contexts could
tell a third party which credentials you hold.
For an unknown URL, put the context in the document or use Turtle or N-Quads.

The list merges the default and named graphs by credential node. Filters apply to
the first 200 credentials. Dates are compared with the device clock, using UTC
when a zone is absent. A proof or status entry only indicates what the data contains.
The workbench does not check signatures, proofs, status lists or schemas. It refuses
JWT and SD-JWT credentials without decoding them.

Open a named credential in **Browse** or **Forms**, or choose **Query this credential**
to put a SELECT in the Query editor without running it. Recover the previous editor
text from **Recent queries**.

## The direct native engine link (desktop)

`src-tauri/src/engine.rs` is the concrete proof of the design's embedding decision: a native
`sparq_core::Graph` behind a `Mutex`, with Tauri commands that mirror the wasm `Store` surface
(`load` / `query` / `query_quads` / `update_in_place` / `explain` / `explain_analyze` / `count` /
`ask` / `store_size`) but backed by the full native store. Its `#[cfg(test)]` tests exercise the
engine calls directly. The foundation frontend runs the in-tab WASM engine in BOTH targets for
**query** (the honest, working-today path). `src-tauri/src/disk.rs` adds the `disk_usage` command
(`sq-cno90`): a recursive `stat()` of `$APPLOCALDATA/workspaces` that returns its real on-disk byte
total for the status bar's disk gauge (least-privilege — confined in Rust to that subtree, follows
no symlink out of it; the byte-summing walk is unit-tested directly).

<!-- [GPT-5.6] sq-n18o5 — browser URL imports now share the compressed-file decoder. -->
For **ingest**, the Import drawer (`sq-ixc3.13`) calls the engine's **native loader** IPC
(`load_path` / `load_text`) when running in the desktop shell: a disk file — including
**compressed** (`.gz` / `.bz2` / `.zst`) streams and **native-only HDT** (`.hdt` / `.hdt.gz`,
behind the crate's opt-in `hdt` feature) — is decoded by the native engine (threads, no ~2 GiB
wasm-tab ceiling) and handed back as N-Quads for the in-tab store to merge (named-graph-
preserving). On the hosted web target, the drawer parses paste, file uploads, and URL responses in
the in-tab WASM engine; compressed uploads and URL responses (`.gz` / `.zip` / `.zst` / `.bz2`)
are decoded in the browser before parsing, while HDT remains native-only. An import is
described by the ingest meter (`lib/ingest-progress.ts`) while it runs: the current step, the
measured time so far, and, only for a step with a known total, a percentage and a time left.
Those steps are a file read or a same-origin download, gzip/ZIP decompression, an N-Triples /
N-Quads parse in the tab (cut into slices of whole lines), and the native loader's file read,
which it reports over a Tauri IPC channel. A Turtle, TriG or JSON-LD parse, a cross-origin
download, zstd/bzip2 decompression and the merge into the store have no such total and stay
indeterminate. A successful import records a `WorkspaceSourceMeta` + a workspace snapshot (the
`sq-atb0` save/open cache). The full on-disk workspace persistence path activates once the shell
grants the `fs` capability (`sq-ixc3.6`).

**Solid pods.** The drawer's **Pod** tab opens a pod by a WebID or an address, on both hosts
(`app/src/lib/solid/`, design in [`research/gui-design.md`](../research/gui-design.md) §2b). Each
document becomes a graph named by its address, and **Re-fetch** in the rail replaces the graphs of
that document or folder. For what is not public the user signs in at their identity provider: in a
second window in the browser, in the system browser for the desktop app, which listens on
`127.0.0.1` until the answer arrives (`src-tauri/src/sign_in.rs`). Keys and tokens stay in memory.
In a browser the pod's server has to allow requests from other sites (CORS), as Solid servers do.

For **federation** (`sq-ixc3.14`), a SERVICE-bearing SELECT/ASK in the Query tool routes to the
native `query_service` command (behind the crate's opt-in `federation` feature, which forwards to
`sparq-engine/service`): the live store's N-Quads snapshot is evaluated natively, joining remote
SPARQL endpoints under the engine's **strict fail-closed egress allowlist** — a SERVICE clause may
dial ONLY the per-workspace `Federation` control's entries (host / host:port / `*.suffix`, the
same grammar as sparq-server's `--service-allow`); everything else, including public hosts, is
refused pre-HTTP. The browser build labels SERVICE **native-only** (CORS) instead of pretending.
CONSTRUCT and DESCRIBE take the same path, also from the Graph view tool. **Stop** ends the wait at
once (`cancel_service_query`); a request already sent cannot be recalled, so the native run ends
when it returns or times out and the late answer is dropped.

**Other servers (desktop).** The page itself can reach no other server: the CSP allows only the
app's own files and IPC, and the window cannot leave the app. `lib/native-fetch.ts` hands every
`fetch` to another server to the native `http_request` command (`src-tauri/src/network.rs`, also
behind the `federation` feature). It asks once for each server (scheme, host and port), in a
dialog of the operating system, and again when a redirect leads to a new one. `query_service` asks
in the same way about the entries of its list. After a yes the app may read any answer of that
server, so an import, an endpoint or a model works without CORS headers there. No cookies are
kept. **Allowed connections…** in the ⌘K palette shows the list and can forget it. The browser build
stays with the browser's own rules.

**Policies (ODRL)** checks the Turtle policy as you type. It lists the rules, marks both
sides of each certain or possible conflict and shows any refusal reason. Compare a second
policy in both directions. An unknown answer means the evaluator could prove neither
containment nor a counterexample. When either document declares a collection or uses
`odrl:partOf`, a negative answer notes that membership evidence can change the decision.
**Add rule** appends one statement and keeps your text.

**Evaluate + preview** shows an explicit decision per requester, the ungated SELECT or ASK,
and the same query over only the named graphs that requester may read. The default graph
starts empty. Malformed policies and refused strategies grant no graphs. This preview does
not enforce access. It uses the requester IRIs you enter. A server uses the authenticated
identity and also applies its own access rules, so its answers can differ.
The preview uses the collection memberships that the policy states. It grants nothing where the
answer depends on whether a requester belongs to a party collection, or where the policy has
rules for part of a graph. A prohibition on displaying, presenting, printing or playing a
graph hides it as well. Desktop uses
`odrl_preview` (feature `odrl`). The browser uses `sparq-policy-wasm` and a temporary
store per requester. Both paths share [preview cases](fixtures/odrl-preview.json).

**Lineage** runs CONSTRUCT or DESCRIBE on a snapshot of the workspace. Edit the list of
input IRIs and optionally name an agent. The PROV-O graph and downloadable Turtle record
name those inputs without attributing individual triples. The activity label gives the
query form and its associated plan holds the query text. **Add to workspace** imports the
derived triples into the graph named by the entity IRI and the record into the default graph.

**Plan explorer → Federated plan** explains one SELECT basic graph pattern with FILTERs,
ORDER BY and LIMIT. Edit the three-source example or add SPARQL, brTPF and TPF sources.
Paste service descriptions and VoID as Turtle or N-Triples. **Read descriptors** alone
fetches those two documents from a URL you enter, without credentials. Planning stays local.
It shows kept and pruned sources, estimated rows and costs, and the requests and filter
placement for each source. **No statistics** marks missing counts and any estimates that
depend on them. It never executes the query.

**Query → Ask** turns a question in plain language into SPARQL with a language model that you
choose: Anthropic or OpenAI with your own key, or any server with OpenAI's chat completions,
such as Ollama on your computer. The app comes with no model and no key. The key goes only to
that service. It stays in the memory of the page and is never saved, so a reload forgets it.
The service gets your question and a summary of the data with sample values. **Show what is
sent** shows the exact text before anything leaves the app. A query with an unknown name or a
syntax error goes back to the model, three requests at most. The query then replaces the text in
the editor and runs. Read it first: a query can run and still answer another question.
For the browser build, start Ollama with `OLLAMA_ORIGINS` set to the page's origin, because it
refuses web pages otherwise. The desktop app needs no such setting.

Build these tools' optional bundles from `js/` before building the GUI.

```sh
npm run build:policy-wasm
npm run build:prov-wasm
npm run build:fedclient-wasm
npm run build:nlq-wasm
```

For **graph exploration**, the Graph view tool has two sides. *One query* draws a CONSTRUCT / DESCRIBE
answer. *Lens* starts from a **graph lens** and opens it node by node: up to five SPARQL queries for the
start graph, expanding a node (`?node` is set), node style (`?type`, `?label`, `?rank`), link style and the
side panel. Lenses are saved in the workspace record and shared as JSON files. A lens can come from
someone else, so `lib/graph-lens.ts` accepts read-only forms only, writes terms into a `VALUES` block with the
shared term writer, and a `SERVICE` clause takes the same allowlisted native path as any other query. An
RDF 1.2 annotation (`rdf:reifies`) is a badge on the link it describes (`lib/graph-model.ts`), on both sides.

For **problem reports**, the title bar's "Report a problem" (also in Cmd-K) shows the exact text
that would be shared, for the user to edit, copy, or open as a prefilled GitHub issue form. The app
sends nothing itself. `lib/app-errors.ts` keeps the most recent errors in memory only, reduced to a
vocabulary of common words and to the position phrases the engine writes: a new error text reads as
`[removed]` until its words are added there. Ordinary words from the user's data can be in the
vocabulary too, so the dialog asks for the text to be read before it is shared.

For **links** out of the desktop app, `open_link` hands the address to the system browser. The
project's own pages open at once. For any other site, such as a link in a form, the app asks once
in a dialog of the operating system, because an address can carry data away.

## File ingest library (`lib/file-ingest.ts`, sq-vnh1v)

The **file ingest library** is a shared zero-server multi-file upload harness for the RDF import (sq-eydh9), SHACL shapes (sq-txrui), and N3 rules (sq-glo5r) surfaces. It operates on a single `IngestResult` contract: every file is `accepted[]` (name, text, bytes) or `rejected[]` (name, reason) — **no silent drops**. 

**Entry points** — `pickFiles(opts)` opens a file picker using File System Access `showOpenFilePicker` where available, falling back to `<input type="file" multiple>` for browser parity (the floor); `collectDroppedFiles(dataTransfer)` extracts files from a drop event (must be called synchronously from the drop handler). Both return each `File` with its `FileSystemFileHandle`, or `null` where the browser has none. `pickTextFiles` and `readDroppedFiles` add the reading as text. All work in the static `/app` export with no server and no Tauri global.

**UI layer** — `<Dropzone>` (standalone dashed panel + keyboard-accessible button), `<DropTarget>` (wraps children as a drop surface with a hover overlay), and `useFileDrop` (raw drag/drop wiring for custom affordances). All three consume the same `IngestResult` contract, so callers surface accepted and rejected files identically.

## Completion and resource lookup

`WorkbenchSparqlEditor` offers variables of the query, prefixes, and the dataset's IRIs, found by
IRI, local name or label. This works in Query, Plan, Graph view, the query builder, lens editors
and the policy editor. The popup opens while a variable, prefixed name or IRI is being typed.
Ctrl+Space or Alt+Down opens it to look up a term by the start of its label. Arrow keys
choose, Enter or Tab inserts, Escape closes. Tab and Enter keep their editing meaning until an
option is chosen. In forms, Tab moves to the next field when no option is chosen.

`lib/sparql-completion.ts` decides what fits at the caret, `lib/dataset-terms.ts` keeps one
completion index per state of the store, and the index itself is `TermCompletion` in the text wasm
bundle, fetched by the first lookup. Both hosts use the same path, because both query the same
in-tab store. The index covers the data as loaded: a term that occurs only in triples added by
inference is not offered. Indexing runs on the page's own thread, so it is off above
`MAX_INDEXED_QUADS`. Ctrl+Space and Alt+Down then say so.

Two other places look up resources in the same index:

- **Form fields that link to a resource** offer matches while a name or an IRI is typed, and Arrow
  down lists them without typing. With `sh:class` or `dash:rootClass`, a field offers only what
  `lib/term-choices.ts` selects for it, by the class hierarchy in the default graph. A new IRI can
  still be typed.
- **The Cmd-K palette** lists matching resources below its commands, and opens one in Browse.

## Reading an imported file again (`lib/local-files.ts`)

The **workspace snapshot is the durable copy** of imported data in every browser. Where the browser
has the File System Access API (Chromium), a file that was picked or dropped, compressed or not,
also gets a **Re-read from disk** button on its row in the rail. The app keeps the file's handle in
IndexedDB, next to the workspace, and the browser may ask for permission again when the button is
pressed. Firefox and Safari show no such button. The desktop app reads files through its native
loader and does not offer it either.

The store does not know where a quad came from, so for each such file the app also keeps the quads
that the file **added**. A re-read:

- removes the quads that belong to the file and are no longer in it, and adds what is new;
- keeps a quad that another import supplied as well, even if every file later drops it. A triple
  added by a SPARQL UPDATE counts as the file's own if the file had already added the same one;
- puts back what the file contains, including triples that were deleted by an UPDATE;
- changes nothing at all if the file is missing, unreadable, not permitted or not valid RDF;
- gives the unnamed nodes of a file that **changed** new labels. A triple that an UPDATE added to
  such a node stays in the store, but is no longer connected to the node from the file.

Picking the same file again updates its row instead of adding one. The handle is dropped when the
user gives up the access (the button next to Re-read) or deletes the workspace.

Blank nodes that a parser generates (`[]` in Turtle) get labels of their own per import
(`lib/source-quads.ts`), so nodes of two imports are never taken for one. Labels written in a
document are kept, also if they look generated, and equal labels in two documents still mean the
same node: fetching an unchanged N-Quads dump again adds nothing.

## Inference (per-workspace entailment) — `sq-tp1m`, `sq-glo5r`

The **Inference tool** (and a compact selector in the Query action row) applies an **RDFS / OWL 2
RL / N3** entailment regime to queries over the live store, **per workspace**. It is real
forward-chaining, not a mock: a non-`off` mode lazily loads the tier-b **W-reason** wasm bundle
(`crates/sparq-reason-wasm`, the same reasoner the site's `/surface/inference` page runs),
materialises the deductive **closure** over the whole dataset (named graphs folded into the
default graph), and runs **read** queries against that closure so an *entailed* triple can match.
It is a **query-time** regime — it never mutates the persisted store; an `UPDATE` always targets
the asserted data and invalidates the cached closure. The chosen mode is **persisted on the
workspace** (`Workspace.inference`) and restored on reopen.

The W-reason bundle is **optional at build time**: `app/scripts/sync-wasm.mjs` copies it into
`public/wasm/reason/` when present and warns-and-skips otherwise, so the frontend build never
hard-fails on it. The CI `gui-app` job builds it (`js`: `npm run build:reason-wasm`) so the
exported artifact ships live inference; a build without it degrades **honestly** — the tool shows
a "reasoner unavailable" state, and a query issued while a non-`off` mode is active then fails with
a clear message (turn inference **Off** to query the asserted data, or rebuild the bundle) rather
than silently returning un-reasoned results.

**N3 mode** carries a persisted rules document list on each workspace. The Inference tool can
author rules inline or bulk-add `.n3` / `.ttl` files, and each document can be enabled, disabled,
or removed independently. At query time the engine combines the enabled rules with an N-Triples
snapshot of the asserted store and runs `reasonN3`; derived ground triples are loaded into the
query-time closure. [SONNET-4.6] This is the honest live-wasm boundary: formula and quoted-graph
conclusions are not inserted because the in-tab store represents ground triples only.

## Query builder

The **Builder tool** draws a query pattern and always shows the SPARQL it stands for; that text is
what runs. Three rules keep it honest:

- Anything on the canvas that cannot be written is left out of the query and named under it.
- Typed SPARQL is shown on the canvas only when the canvas can hold all of it. Otherwise the canvas
  is frozen and the text stays as typed.
- Pickers list what occurs in the store, with counts. Entries that only a SHACL shape declares are
  marked.

The draft is saved with the workspace (`Workspace.builderDraft`). The workspace record treats it as
opaque text; its format and version belong to `app/src/lib/builder-draft.ts`.

## GeoSPARQL and vector search

Both tools load their own wasm bundle on first use in the web and desktop builds.
They read the workspace again after an edit. When no usable source is found,
**Add sample data** appends examples to the workspace on request.

- **GeoSPARQL** runs SELECT and ASK with `geof:` functions. Enable **Compute topology
  properties** to evaluate relations such as `geo:sfWithin` from the geometries.
  Select a row or a shape on the plain longitude and latitude grid to highlight both.
  The grid fetches no map tiles. It lists the reasons it cannot draw a geometry.
- **Vector** runs an exact cosine scan. Choose **Label spelling** to hash labels.
  This compares spelling, not meaning. Alternatively, load a JSON object keyed by
  IRI or select a predicate containing comma-separated numbers or JSON arrays.
  Choose a seed and `k`, then select a neighbour to use it as the next seed.
  **Advanced SPARQL** supports `vec:nearest` and `vec:search`.

Build the [GeoSPARQL](../crates/sparq-geo-wasm/README.md) and
[vector](../crates/sparq-vectors-wasm/README.md) bundles with `npm run build:geo-wasm`
and `npm run build:vectors-wasm` in `js/` before building the app.

## Shared TS client

The frontend consumes the framework-agnostic `@sparq/client`
([`packages/sparq-client`](../packages/sparq-client)) for the wasm `Store` type surface, the
loaders, and the result-shaping helpers — the **same package the site uses** — so the GUI is a
**zero-new-copy** consumer, not a third hand-redeclaration of the engine's TS surface.

## Honesty

No performance number is baked in — the status bar shows the **measured** latency of the query you
just ran, labelled as such (this work box / CI runner is non-canonical). The ZK/MPC tools are
**research-grade and not externally audited** (the v1 ZK verifier is internally re-audited only,
external accredited-cryptographer sign-off is pending; `sparq-mpc` is honest-majority semi-honest
only, and the site's MPC demo is an in-tab JS simulation, not live MPC) — the tool stubs carry
those caveats verbatim and never present either as a settled cryptographic guarantee. A
`walkthrough`/`soon` tool is never silently dressed up as `live`.
