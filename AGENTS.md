# Repository Guidelines

- Prefer the smallest correct change; add no abstraction or dependency without a real need.
- Preserve unrelated worktree changes; avoid destructive Git unless explicitly requested.
- Use pnpm only. Check the Node.js and pnpm ranges in [package.json](./package.json);
  [mise.toml](./mise.toml) pins known-good versions.
- Primary desktop stack (NSH + Rust): `apps/desktop-nsh` (NSH TSX UI + thin Rust extension
  `apps/desktop-nsh/ext/deepchat-native`), in-process Rust core (`native/deepchat-core`,
  `native/deepchat-storage`, `native/deepchat-infra`), and shared contracts (`src/shared`).
  Legacy Electron/Vue directories (`src/main`, `src/preload`, `src/renderer`) are transitional
  pending post-cutover removal; do not add new Vue or Electron features.
- Tests: use `nsh test apps/desktop-nsh` for desktop UI, `cargo test` for `native/deepchat-*` and
  `apps/desktop-nsh/ext/deepchat-native`, and Vitest in `test/main` for shared/host adapters; run
  the smallest relevant suite.
- Default to implementation-first development: inspect and design, complete the planned code change,
  then decide what new verification is needed. Do not default to TDD unless explicitly requested or
  a minimal executable reproduction is required to understand a complex failure.
- Existing checks may run at any time. Treat new tests as regression protection, not implementation
  scaffolding; remove temporary probes and tests before handoff.
- Commit only the smallest durable tests for user-visible behavior, documented contracts,
  persistence or migration, lifecycle or concurrency, recovery, security boundaries, or proven
  regressions. Prefer no new test to implementation-coupled coverage.
- Keep native capabilities behind typed shared contracts (`src/shared/contracts/`) and the NSH
  bridge (`apps/desktop-nsh/src/api/` + `deepchat-native` Rust extension).
- Keep executable previews on a separate sandbox origin with web security enabled; never grant
  app-origin privileges to untrusted preview content.
- Use NSH localization (`tr()` + `apps/desktop-nsh/locales/`) for user copy and existing NSH UI
  primitives (`apps/desktop-nsh/src/ui/`); run `pnpm run nsh:locales:check` and
  `pnpm run nsh:icons:check` when UI strings or icons change.
- Follow Oxfmt: single quotes, no semicolons, 100 columns.
- Before editing, inspect ownership, callers, tests, and nearby patterns; fix the root cause.
- Before handoff run format, lint, `nsh check apps/desktop-nsh`, locale/icon/type checks, and
  relevant test suites.
- Keep `package.json` and `apps/desktop-nsh/nsh.json` versions synchronized, and keep provider and
  ACP registry refreshes produced by normal builds.
- Use Conventional Commits (`type(scope): subject`, subject description <=50 chars); never add AI co-authors.
- Target routine PRs to `dev`; only release branches target `main`.
- Assess scope first; use SDD only for large features or complex changes, never small local work.
- For UI changes, include concise BEFORE/AFTER ASCII layouts in the PR.
