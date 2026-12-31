# Repository Guidelines

- Prefer the smallest correct change; add no abstraction or dependency without a real need.
- Preserve unrelated worktree changes; avoid destructive Git unless explicitly requested.
- Toolchain is pure Rust + NSH + standalone native Biome (no Node.js or JavaScript package
  manager). Check [mise.toml](./mise.toml) for pinned versions and root
  [Cargo.toml](./Cargo.toml) for workspace membership.
- Architecture ("DeepChat is the car, Dim is the engine"):
  - Desktop app: `apps/desktop-nsh` (NSH TSX UI + thin Rust extension
    `apps/desktop-nsh/ext/deepchat-native`).
  - Vendored Dim engine (`native/dim/`): minimal MIT harness & leaf crates (`dim-agent-types`,
    `dim-agent-runtime`, `dim-agent-capabilities`, `dim-agent-aimux`, `dim-agent-questions`,
    `dim-session-title`, `dim-agent-attachments`, `dim-codemode`, `dim-ocr`, `dim-modality`,
    `dim-modality-aimux`, `dim-image-understanding`, `dim-goal`, `dim-agent-scheduler`), tracked
    in `native/dim/UPSTREAM.json` and synced/verified via `cargo xtask sync-dim`. Keep DeepChat
    product logic out of `native/dim/`.
  - DeepChat product layer: `native/deepchat-core` (integrating Dim through narrow host traits and
    `DeepChatPlugin`), `native/deepchat-storage` (SQLCipher `app_db/agent.db` implementing
    `TimelineStore`), `native/deepchat-infra`, native local-control CLI (`native/deepchat-cli`),
    and pure-TS shared contracts (`src/shared/`, zero runtime schema libraries).
  - Repo automation: `xtask/` (`cargo xtask <cmd>`, or `./scripts/x <cmd>` on macOS/Linux and
    `scripts\x.cmd <cmd>` / `scripts\x.ps1 <cmd>` on Windows).
- Dev entrypoint: `nsh run apps/desktop-nsh`.
- Tests: use `cargo test --workspace` (or `cargo test -p <crate>`) for Rust crates and `xtask`,
  `nsh test apps/desktop-nsh` for desktop UI and shared TS, or unified `cargo xtask test`; run the
  smallest relevant suite.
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
- Use NSH localization (`tr()` + `apps/desktop-nsh/i18n/` -> `apps/desktop-nsh/locales/`) for user
  copy and existing NSH UI primitives (`apps/desktop-nsh/src/ui/`); run `cargo xtask locales --check`
  and `cargo xtask icons --check` when UI strings or icons change.
- Follow [biome.json](./biome.json) (single quotes, no semicolons, 100 columns) for TS/TSX/JSON and
  `cargo fmt` / `cargo clippy` for Rust (`cargo xtask fmt`, `cargo xtask lint`).
- Before editing, inspect ownership, callers, tests, and nearby patterns; fix the root cause.
- Before handoff run `cargo xtask ci` (or individual `fmt --check`, `lint`, `locales --check`,
  `icons --check`, `check-boundaries`, `nsh check apps/desktop-nsh`, and relevant test suites).
- Single app version source of truth: [apps/desktop-nsh/nsh.json](./apps/desktop-nsh/nsh.json)
  (synchronized with [CHANGELOG.md](./CHANGELOG.md)). Refresh upstream registries via
  `cargo xtask sync-providers` and `cargo xtask sync-acp` when needed.
- Use Conventional Commits (`type(scope): subject`, subject description <=50 chars); never add AI co-authors.
- Target routine PRs to `dev`; only release branches target `main`.
- Assess scope first; use SDD only for large features or complex changes, never small local work.
- For UI changes, include concise BEFORE/AFTER ASCII layouts in the PR.
