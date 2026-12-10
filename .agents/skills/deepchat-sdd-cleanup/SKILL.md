---
name: deepchat-sdd-cleanup
description: Use only when a developer explicitly asks to clean or audit DeepChat temporary SDD artifacts and documentation boundaries. Inspects `.sdd/` for completed, abandoned, or stale goals, removes temporary folders after extracting durable non-code facts into docs/requirements or docs/decisions, and verifies docs/ contains only rules, requirements, decisions, and the index.
---

# DeepChat SDD Cleanup

## Rule

Run this skill only when the developer explicitly asks for SDD cleanup, documentation tidying, or
removal of completed or stale artifacts. Do not run it as an automatic final step of ordinary
feature, bug, architecture, or release work.

## Workflow

1. Inspect `git status` and every folder under `.sdd/`.
2. For each goal, determine whether it is active, completed, or abandoned from its plan state,
   implementation evidence, and validation results.
3. For completed or abandoned goals:
   - extract any still-durable non-code fact into `docs/requirements/` or `docs/decisions/`;
   - keep exactly one copy of each fact;
   - delete the `.sdd/<goal>/` folder.
4. Keep active goals with unchecked implementation steps. Never delete unresolved open questions.
5. Verify `docs/` contains only `README.md`, `rules/`, `requirements/`, and `decisions/`.
6. Check that requirements and decisions contain no file paths, type names, function names, SQL,
   IPC names, CLI spellings, configuration keys, or dependency versions.
7. Check that code comments do not link to deleted documentation or restate architecture.

## Cleanup Rules

- Completed goal: delete `spec.md` and `plan.md` after durable non-code facts are extracted.
- Abandoned goal with no durable fact: delete the whole folder.
- Stale draft superseded by code, tests, or a newer decision: delete it instead of keeping history.
- Historical plans and acceptance logs are not documentation; Git preserves them.
- Do not touch unrelated worktree changes.
- Do not edit runtime baselines under `scripts/baselines/` unless the developer explicitly includes
  them in the cleanup request.

## Validation

- Run `rg -n "docs/(architecture|features|issues|guides)|NEEDS CLARIFICATION" .sdd docs AGENTS.md .agents/skills`
  and inspect any stale policy references.
- Run `rg -n "docs/(architecture|features|issues|guides)" src test scripts .github`.
- Run `git status --short`.
- For Markdown-only cleanup, formatting commands are optional unless repository instructions or
  generated files require them.
