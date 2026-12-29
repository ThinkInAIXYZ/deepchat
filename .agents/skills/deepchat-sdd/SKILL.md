---
name: deepchat-sdd
description: Use before substantial DeepChat code, configuration, documentation, test, build, feature, issue, refactor, or architecture changes that need a durable RFC and an explicit execution path. Stores temporary RFCs under `.sdd/<goal>/`, uses plan.md as the only tracker, defaults to implementation-first validation, and asks before optional GitHub issue sync unless the developer explicitly requested it.
---

# DeepChat SDD

## When To Use

Use this skill before substantial DeepChat source, configuration, test, build, release-workflow, or
project-structure changes that need shared context or a durable decision record.

Skip SDD for trivial or tightly localized work unless the developer explicitly asks for it:

- visual/style fixes, copy changes, and small UI layout adjustments
- simple localized logic changes with a clear owner module
- routine docs edits that do not change project direction
- release metadata already covered by the release flow

If scope is unclear, inspect first and then ask whether SDD is wanted instead of creating artifacts
by default.

## Workflow

1. Inspect the current code, tests, and nearest documentation before writing anything.
2. Decide whether the work is substantial enough for SDD; skip artifacts for trivial or local work.
3. Create one kebab-case folder per goal under `.sdd/<goal>/`. If one request contains multiple
   independent goals, split them.
4. Write or update `spec.md` and resolve every question that could change the implementation.
5. For multi-slice work, write `plan.md` as the only execution tracker. Do not create `tasks.md`.
6. Implement against existing DeepChat patterns:
   - Vendored minimal Dim harness under `native/dim/` (keep DeepChat product logic out of
     `native/dim/`, track upstream sync via `native/dim/UPSTREAM.json` and `cargo xtask sync-dim`)
   - DeepChat Rust product ownership (`native/deepchat-core`, `native/deepchat-storage`,
     `native/deepchat-infra`, `native/deepchat-cli`) and thin native host integration
     (`apps/desktop-nsh/ext/deepchat-native`)
   - pure TypeScript shared contracts in `src/shared/contracts/`
   - typed bridge clients (`apps/desktop-nsh/src/api/`) instead of ad-hoc transport calls
   - NSH TSX signal-based UI (`apps/desktop-nsh/src/`) and `tr()` + `apps/desktop-nsh/i18n/` ->
     `apps/desktop-nsh/locales/` for user copy
   - cross-platform Rust repo automation in `xtask/` (`cargo xtask <cmd>`)
7. Complete the planned implementation before deciding whether to author new tests. Existing checks
   may run at any time.
8. Review the whole change for hidden side effects, compatibility, failure behavior, performance,
   security, naming, and maintenance cost.
9. Select the smallest useful validation, remove temporary probes, and add durable tests only for
   qualifying behavior or contracts.
10. Update `plan.md` or the complex-bug checklist as coherent slices land.
11. On completion, extract any durable non-code facts into `docs/requirements/` or `docs/decisions/`,
    then delete the `.sdd/<goal>/` folder. Git preserves history.

## Required Artifacts

Feature, architecture, migration, and refactor goals use:

- `spec.md`: the normative RFC covering context, goals, non-goals, design, ownership, interfaces,
  invariants, compatibility, acceptance criteria, and open questions.
- `plan.md`: ordered implementation steps and live completion state, followed by whole-change
  review, validation selection, cleanup, and quality gates.

Complex bug goals normally use `spec.md` alone: issue description, impact, root cause or suspected
location, fix design, concise implementation checklist, validation outcome, and linked GitHub issue
when one exists. Add `plan.md` only when the bug has multiple independently trackable slices.

Resolve every `[NEEDS CLARIFICATION]` marker before implementation. Prefer skipping SDD over
creating a token artifact.

## Artifact Boundaries

Write `spec.md` as an RFC. It must constrain local code decisions without becoming a file-by-file
task list. Acceptance criteria describe observable outcomes or independently verifiable contracts,
not a test inventory.

Use `plan.md` as both plan and tracker. Organize it into ordered checkbox sections whose steps are
coherent, reviewable slices. Include the objective, ownership boundary, essential guidance,
dependencies, and completion condition. Reference the spec instead of repeating its design.

Do not restate code structure, type definitions, file paths, SQL, IPC names, or configuration keys
in these artifacts. Code and tests are the source of truth for implementation facts.

## GitHub Issue Sync

Do not sync GitHub issues by default. Issue sync is a follow-up record, not a gate for local SDD or
implementation. Only create or link an issue when the developer explicitly asks, or after asking and
getting approval once the scope is clear.

Eligible work is limited to complex bugs and whole new features or major rewrites. If eligibility is
unclear, ask. Never self-authorize issue creation because `gh` is installed or authenticated.

When approved:

- Feature issues use `[feature]`; bug issues use `[bug]`. Create a missing label when `gh` has
  permission.
- Record the issue URL or number in the SDD artifact.
- If `gh` is unavailable or unauthorized, continue local-only and note the limitation.
- Include `Closes #NNN` in the PR body so GitHub closes the issue after merge.

## Implementation-First Validation

Implementation-first means finishing the planned implementation before deciding whether to author
new tests. It does not prohibit running existing tests, type checking, linting, builds, or manual
checks during development.

New test code before implementation is exceptional. Use it only when the developer requests TDD, a
minimal executable reproduction is required to understand a complex failure, or migration,
concurrency, recovery, or protocol compatibility needs characterization of current behavior. Record
the reason in one sentence in `plan.md` or the complex-bug spec.

After implementation, choose among:

- existing tests and static or build checks;
- temporary probes, scripts, or tests that must be removed before handoff; and
- the smallest durable regression tests for user-visible behavior, documented cross-module
  contracts, persistence or migration, lifecycle or concurrency, recovery, security boundaries, or
  proven regressions.

Do not retain tests that mirror private control flow, assert incidental call order, duplicate the
implementation through mocks, or exist only to increase coverage.

## Cleanup And Validation

- Do not clean unrelated SDD goals during ordinary work.
- Use the separate `deepchat-sdd-cleanup` skill only when the developer explicitly asks to clean or
  organize temporary SDD artifacts.
- Before handoff run `cargo xtask fmt --check` (or `cargo xtask fmt`), `cargo xtask locales --check`,
  `cargo xtask icons --check`, `cargo xtask lint`, `cargo xtask check-boundaries`, and
  `nsh check apps/desktop-nsh` (or unified `cargo xtask ci`) when app code, tests, locales, or
  project docs changed. Run the smallest relevant test suite (`cargo test --workspace` /
  `cargo test -p <crate>` and `nsh test apps/desktop-nsh`).
