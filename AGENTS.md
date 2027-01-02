# AGENTS.md — sparq

## What sparq is

sparq is an experimental RDF store and SPARQL 1.1 engine written in Rust.
It encodes RDF terms in a dictionary, indexes triples in six orders and runs
queries in parallel or as streams. It can also work with data on disk.
Its public APIs are unstable.

Start with [the skill index](skills/SKILL.md) to use sparq from an application.
For changes to this repository, follow the rules here and the relevant guides
below. These rules apply to every agent, including delegated work. They take
precedence over conflicting guidance in [role prompts](.claude/agents/).

## Agent working rules

<a id="worktree-isolation--every-mutating-agent-gets-its-own-worktreebranch"></a>
<a id="the-sub-agent-shared-contract--write-terse-task-only-briefs"></a>
### Before editing

1. Check the task against current code, open work and the evidence. Report a
   false premise, an existing implementation or an unsubstantiated claim.
   Avoid empty pull requests. Give collaborators a clear scope and ownership.
2. Use your own branch and working tree for changes. Start new branches from
   current `main`. Fetch it first. Never switch another agent's checkout.
   Concurrent writers need separate Git worktrees. Readers can share a checkout.
3. Follow the [worktree lifecycle](docs/contributing/worktrees.md) when starting
   and finishing work. Check for local changes before reusing a checkout.
4. A permission denial is final. Report the blocked action and why it was
   needed. Never retry through another tool. The maintainer owns the role
   prompts in `.claude/agents/`. Propose edits separately.

<a id="standing-rule--proceed-without-waiting-for-the-maintainers-greenlight-2026-06-21"></a>
### While working

- Use `bd ready` to find unblocked work. Track tasks and follow-ups as beads.
  Record unrelated discoveries there or in a GitHub issue. If you cannot write
  the graph, list them for its owner. Keep them out of unrelated patches.
- Never edit or stage `.beads/` by hand. Never put pending work, checklists of
  unfinished tasks or session logs in tracked Markdown.
- For a decision, credential or external action only a person can supply, record
  the exact request under `needs:user` and surface it at session end.
  Otherwise use judgment, proceed within your authority and record the decision.
  Never claim an unaudited ZK or MPC capability is sound.
- Keep the core independent of optional capabilities. Make new capabilities
  opt-in and protect the lean WebAssembly build. See the build guide for
  existing feature defaults and frontend loading rules.
- When a defect can affect multiple crates or bindings, check every surface.
  Prefer a shared fix. Record outstanding parity and consolidation work.
- Update docs alongside code. Keep the root README focused on capabilities,
  standards and links. Use [the terminology guide](skills/terminology/SKILL.md).
  Cite generated performance data instead of copying figures into Markdown.

<a id="public-api--skillmd-maintenance-rule"></a>
<a id="maintenance-rule-required--read-before-changing-any-public-surface"></a>
### Public interfaces

Update the matching `skills/<surface>/SKILL.md` files in the same change as
the API. This covers public Rust items, CLI behavior, HTTP routes and shapes,
and Python or JavaScript bindings. Check every affected surface. For a new
surface, add a skill and link it from the skill map and README.

### Before submitting

1. Inspect the diff and stage explicit paths only. Never use `git add -A`.
   Credit contributors in Git trailers (`Co-Authored-By:` for the writing
   model where authorized). Keep model names and tags out of source, comments
   and documentation. Check with `scripts/model_tags.py --check`.
2. Start with `python3 scripts/preflight.py` on the committed diff. Use the
   [change checklist](docs/contributing/checks.md) and
   [author checks](docs/contributing/review.md#author-checks) to select
   additional tests. Run the workspace checks and affected ratchets.
3. Fix real failures or report them. Never disable, weaken or broadly exclude
   checks. Report what actually ran, what failed and what remains unverified.
   Never fabricate work, test results or measurements.
4. Identify agent authorship on the first line of issues, pull requests and
   comments. Request review, resolve every review thread and verify `ci-fast`.
   Follow [branch protection](docs/branch-protection.md) for landing changes.
   Only the release train handles its scheduled version PR.
5. Watch the next affected main and nightly runs after landing. Fix failures
   promptly. Follow the holds in branch protection when main is red.

<a id="proactively-maintain-this-file-and-the-skills"></a>
## Where to find the detailed rules

When you learn a durable convention, update its guide or skill in the same
change. Keep universal instructions here and add a link when creating a guide.
Paths in commands are relative to the repository root.

### Project and code

<a id="skills--how-to-use-sparq-from-your-code"></a>
- [Using the packages and selecting a skill](docs/contributing/surfaces.md)
<a id="working-on-this-repo-contributor-agents"></a>
- [Build, lint, feature defaults and conformance](docs/contributing/build.md)
<a id="sparq-substrate-shared-eval-substrate"></a>
- [Shared evaluation primitives](docs/contributing/substrate.md)
<a id="substrate-boundary-what-lives-in-sparq-substrate-vs-what-stays-engine-private-durable-architecture-fact"></a>
- [What stays private to the engine](docs/contributing/substrate.md#engine-boundary)
<a id="fix-a-shared-issue-everywhere-it-applies--cross-cratecross-surface-parity"></a>
- [Public API changes and cross-surface fixes](docs/contributing/interfaces.md)
<a id="documents-must-stay-current--research-records-become-architecture-docs"></a>
- [Keeping docs current and graduating design records](docs/contributing/documentation.md)
<a id="repository-hygiene--where-things-live-read-this-it-keeps-the-repo-clean-by-default"></a>
- [Where to put work and which terminology to use](docs/contributing/documentation.md#repository-hygiene)

### Tasks and collaboration

<a id="task-tracking--beads-not-markdown-todos"></a>
- [Task tracking with beads](docs/contributing/tasks.md)
<a id="inputs-needed-from-the-user--the-needsuser-bead-queue"></a>
- [Decisions that need the user](docs/contributing/tasks.md#user-input)
<a id="helper-scripts-bead--worktree-bookkeeping"></a>
- [Helper scripts and their defaults](docs/contributing/tasks.md#helper-scripts)
<a id="worktree-lifecycle--remove-every-worktree-the-moment-its-task-is-done"></a>
- [Worktree isolation, cleanup and disk space](docs/contributing/worktrees.md)
<a id="upstream-blockers--roll-your-own-then-contribute-back"></a>
- [Upstream blockers and local patches](docs/contributing/upstream.md)
<a id="upstream-contributions--how-to-open-the-pr-the-n3js-practice"></a>
- [Opening a third-party pull request](docs/contributing/upstream.md#upstream-pull-requests)

### Testing and review

<a id="post-batch-re-evaluation-checklist--what-to-re-run-after-a-change"></a>
- [Checks by change type](docs/contributing/checks.md)
<a id="zk-circuit-member-checklist--adding-or-removing-a-zkcompose-member"></a>
- [Circuit membership checks](docs/contributing/checks.md#circuit-membership)
<a id="new-parser-correctness-checklist--shipping-a-hand-written-parser"></a>
- [Parser checks](docs/contributing/checks.md#new-parsers)
<a id="review-lessons--checkable-rules-distilled-from-caught-defects"></a>
- [Review evidence](docs/contributing/review.md)
<a id="author-pre-flight--run-these-on-your-own-diff-before-you-report-done"></a>
- [Author checks](docs/contributing/review.md#author-checks)
<a id="hermetic-suites-must-be-unable-to-reach-the-network--poison-the-runners"></a>
- [Hermetic tests and mutation harnesses](docs/contributing/review.md#hermetic-tests)
<a id="contribution-workflow--prs-reviews-resolved-ci-fast"></a>
<a id="contribution-workflow--prs-reviews-resolved-the-ci-summary-gate"></a>
- [Pull requests, review and merge requirements](docs/contributing/pull-requests.md)
<a id="monitor-ci-on-main-after-merging--and-fix-red"></a>
- [CI selection and monitoring main](docs/contributing/ci.md)
<a id="where-this-runs-build-profiles-deploy-images"></a>
- [Build profiles, work machines and deployment images](docs/contributing/build-hosts.md)
<a id="no-hard-coded-performance-numbers"></a>
- [Performance checks and reporting](docs/contributing/performance.md)
