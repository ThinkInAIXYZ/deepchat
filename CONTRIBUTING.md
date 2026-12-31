# Contributing to DeepChat

We welcome bug reports, fixes, feature proposals, and maintainers.

## Development Process

We use GitHub for issues and pull requests.

- Small fixes can be developed on `dev` after checking basic functionality and startup.
- Major features and refactors should use a short-lived feature branch and merge into `dev` after review.
- External contributors should fork the repository and open pull requests against `dev`.
- Release branches and `main` follow [the release channel rules](./docs/rules/release-channels.md).

## Architecture Overview

DeepChat follows a **"DeepChat is the car, Dim is the engine"** architecture with a unified Rust
workspace (`Cargo.toml`) and a native NSH desktop shell (no Node.js runtime or JavaScript package
manager required):

- **Desktop App (`apps/desktop-nsh`)**: NSH TSX UI (`src/`, `i18n/`, `locales/`, `assets/`) + thin
  Rust extension (`apps/desktop-nsh/ext/deepchat-native`). `apps/desktop-nsh/nsh.json` is the
  single source of truth for the application version.
- **Vendored Dim Engine (`native/dim/`)**: Minimal MIT agent harness and reusable leaf crates
  (`dim-agent-types`, `dim-agent-runtime`, `dim-agent-capabilities`, `dim-agent-aimux`,
  `dim-agent-questions`, `dim-session-title`, `dim-agent-attachments`, `dim-codemode`, `dim-ocr`,
  `dim-modality`, `dim-modality-aimux`, `dim-image-understanding`, `dim-goal`,
  `dim-agent-scheduler`) sourced from [arcships/dim](https://github.com/arcships/dim) (`dim-app-server`,
  `dim-cli`, `dim-acp`, and `web/` are excluded). Upstream ref and file digests are tracked in
  `native/dim/UPSTREAM.json` and synced via `cargo xtask sync-dim`.
- **DeepChat Product Layer (`native/deepchat-core`, `native/deepchat-storage`,
  `native/deepchat-infra`, `native/deepchat-cli`)**: Owns SQLCipher storage (`app_db/agent.db`
  implementing Dim's `TimelineStore`), plugin lifecycle, CUA/Freefall & YoBrowser, Knowledge Base,
  Agent Memory, Skill catalog & auto-skill drafts, per-session MCP management, ACP external agents,
  Remote/IM channels, Provider/OAuth/Secret catalog, and the native `deepchat` local-control CLI —
  feeding Dim through narrow host traits and `DeepChatPlugin` (`ToolRegistry`/`ToolProvider`,
  `PrepareContext`, `LoadPrompt`, `Permission::advisors`).
- **Shared Contracts (`src/shared/`)**: Pure TypeScript types and typed route/event descriptors
  (zero runtime schema libraries, no external JavaScript packages).
- **Repo Automation (`xtask/`)**: Cross-platform Rust automation invoked via `cargo xtask <cmd>`
  directly, or `./scripts/x <cmd>` (macOS/Linux) and `scripts\x.cmd <cmd>` / `scripts\x.ps1 <cmd>`
  (Windows).

## Local Development Setup

1. Install [Rust](https://www.rust-lang.org/), [NSH CLI](https://nsh.dev/), and
   [Biome](https://biomejs.dev/). [mise.toml](./mise.toml) pins known-good versions (`cargo xtask`
   can also download pinned Biome on demand). No Node.js or JavaScript package manager is required.
2. Install platform build prerequisites:
   - **macOS**: Xcode Command Line Tools
   - **Windows**: Visual Studio C++ Build Tools
   - **Linux**: GTK4, WebKitGTK 6, and libsecret development headers
3. Install the repository commit hook (optional, recommended):

   ```bash
   cargo xtask hooks-install
   ```

4. Start the development application:

   ```bash
   nsh run apps/desktop-nsh
   ```

5. *(Optional)* Only if testing features that spawn optional external runtimes (`uv`, `node`,
   `cloudflared`), stage them with:

   ```bash
   cargo xtask install-runtime
   ```

Packaged builds bundle the native runtime and native `deepchat` CLI (`native/deepchat-cli`); end
users do not need Rust or Node.js.

## Contributor Practices

- Keep changes focused and describe the user-visible or maintenance outcome in the pull request.
- Keep native capabilities, secrets, and storage behind typed shared contracts
  (`src/shared/contracts/`) and the NSH bridge (`apps/desktop-nsh/src/api/` +
  `apps/desktop-nsh/ext/deepchat-native`); never expose credentials or raw handles to the UI layer.
- Keep executable previews on a separate sandbox origin with web security enabled.
- Put user-facing UI copy through NSH localization (`tr()` + `apps/desktop-nsh/i18n/` ->
  `apps/desktop-nsh/locales/`) and reuse existing UI primitives (`apps/desktop-nsh/src/ui/`).
- Keep DeepChat product logic out of `native/dim/`. When syncing upstream Dim, use
  `cargo xtask sync-dim --rev <ref>` and verify digests with `cargo xtask sync-dim --check`.
- Do not commit generated build output, credentials, tokens, or private user data.

### Provider presets

Reuse an existing in-process Rust driver in `native/deepchat-core/src/providers.rs` and
`native/deepchat-core/src/llm.rs` (with catalog metadata in `resources/model-db/providers.json`).
Include the test model ID and the result of a real native chat turn in the PR.

If the driver lacks a required capability, submit that capability separately and land it first.
Keep provider preset additions separate from vendored Dim updates or unrelated runtime refactors.

## Code Style and Validation

- **TypeScript / TSX / JSON**: Use NSH TSX UI (`apps/desktop-nsh`) and pure TypeScript
  (`src/shared`). [biome.json](./biome.json) enforces single quotes, no semicolons, and 100-column
  lines.
- **Rust**: Follow `cargo fmt` and `cargo clippy --workspace --all-targets -- -D warnings`.
- **Commits**: Use Conventional Commits (`type(scope): subject`, subject <=50 characters); never
  add AI co-author trailers.
- Before review, run the unified cross-platform checks (via `cargo xtask <cmd>`, `./scripts/x <cmd>`,
  or `scripts\x.cmd <cmd>`):

  ```bash
  cargo xtask fmt --check       # cargo fmt + Biome format (omit --check to write)
  cargo xtask lint              # cargo clippy + Biome lint
  cargo xtask locales --check   # validate i18n & check generated locales
  cargo xtask icons --check     # check committed Lucide SVGs & icon registry
  cargo xtask check-boundaries  # zero-Electron/Vue import guard
  nsh check apps/desktop-nsh    # Rust extension + NSH TypeScript check
  cargo xtask test              # cargo test --workspace + nsh test apps/desktop-nsh
  ```

  Or run the full pre-PR gate in one command:

  ```bash
  cargo xtask ci
  ```

- During iteration, run the smallest relevant suite (`cargo test -p <crate>`,
  `cargo test --workspace`, or `nsh test apps/desktop-nsh`) and report anything not run in the PR.

## Pull Request Process

1. Keep the pull request focused and describe affected behavior or contracts.
2. Include concise BEFORE/AFTER ASCII layouts and/or screenshots for UI changes.
3. Target `dev` for routine work and obtain maintainer approval before merge.
4. Target `main` only from an approved release branch (`release/<version>`) whose commit is already
   on `dev`.
5. Link related issues when applicable; do not include secrets or private data.

## Questions

Open an issue with the `question` label for contributor questions.

## License

Contributions are licensed under the project's [LICENSE](./LICENSE).
