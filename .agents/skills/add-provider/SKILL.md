---
name: add-provider
description: Add a DeepChat LLM provider through explicit reviewed source changes. Use when a developer asks Codex to add a provider, provider profile, upstream provider config, model catalog mapping, provider auth behavior, or a special provider adapter in this repository.
---

# Add Provider

## Goal

DeepChat owns provider presets, credentials, model discovery, model capability metadata, and
in-process Rust streaming inference drivers (`native/deepchat-core`). Keep shared model catalog
data in `resources/model-db/` and `native/deepchat-core/src/providers.rs`, and verify the wire
driver independently of the catalog entry.

## Required Inputs

Collect or derive these before editing source:

- Provider ID in kebab case.
- Display name.
- API type or known transport family (`openai-completions`, `openai-responses`, `anthropic`,
  `gemini`, `ollama`, `bedrock`, `vertex`, `new-api`, etc.).
- Default base URL.
- Auth type: API key, no auth, OAuth, profile credentials, or provider-specific credential.
- Model metadata source: built-in config, `resources/model-db/providers.json`, live model fetch,
  or custom only.
- Test model ID and check strategy.
- Official website, API key URL, docs URL, model list URL.
- Request quirks: headers, endpoint suffixes, route rewrites, streaming shape, tool-call support,
  reasoning support, image/audio/embedding endpoints, or proxy requirements.

## Supported Paths

### Existing Driver

For a user-configured endpoint, use the matching API type to verify compatibility. In Add Provider,
**OpenAI Completions** sends `/chat/completions` and **OpenAI Responses** sends `/responses`.

For a built-in preset, inspect:

- `native/deepchat-core/src/providers.rs` (provider registry, built-in presets, model discovery,
  connection checks, and transport routing).
- `native/deepchat-core/src/llm.rs` and `native/deepchat-core/src/chat.rs` (streaming request
  execution, tool calling, reasoning blocks, and multimodal content encoding).
- `resources/model-db/providers.json` (upstream model catalog metadata, refreshed via `cargo xtask sync-providers`).
- `src/shared/contracts/routes/providers.routes.ts` (pure TypeScript route descriptors).
- `apps/desktop-nsh/src/features/settings/pages/ProvidersPage.tsx` (settings UI, only change
  fields when existing forms cannot represent the required configuration).

A compatible new brand can reuse an existing Rust wire driver without adding a new protocol branch.

### Special Provider

Choose the code owner based on the required behavior:

- Model discovery, connection checks, and custom headers live in
  `native/deepchat-core/src/providers.rs`.
- Interactive OAuth / account flows live in `native/deepchat-core/src/oauth.rs` and
  `src/shared/contracts/routes/oauth.routes.ts`, with secrets persisted via
  `apps/desktop-nsh/ext/deepchat-native/src/secret_store.rs` (`dcn1` OS secret store).
- New wire protocols or streaming/tool-call dialects live in `native/deepchat-core/src/llm.rs`
  with unit tests covering SSE chunk parsing, tool calls, and reasoning extraction.
- Provider icons and localized strings live in `apps/desktop-nsh/assets/llm-icons/`,
  `apps/desktop-nsh/src/ui/ProviderIcon.tsx`, and `apps/desktop-nsh/i18n/` (compiled into
  `apps/desktop-nsh/locales/` via `cargo xtask locales`).

## Guardrails

- Do not introduce dynamic `ProviderRuntimeDefinition`, generated runtime manifests, or runtime
  package-name inference.
- Do not install provider SDK packages automatically.
- Do not execute provider network requests or secret handling in the NSH UI layer.
- Do not store OAuth credentials in provider API-key fields; keep OAuth payloads in the dedicated
  OS secret-store entries.
- Keep secrets out of provider catalogs, database projections that are exported, and logs.
- Do not add a special provider when a known transport and explicit config are sufficient.
- Do not modify vendored crates under `native/dim/` for provider-specific product rules; keep
  DeepChat provider presets, discovery, and auth in `native/deepchat-core/`.
- Reject the request when the required inputs cannot identify a safe path.

## Workflow

1. Read `docs/requirements/providers-and-auth.md` and `docs/decisions/provider-runtime.md`
   when the provider work touches product behavior or architecture. Update an active
   `.sdd/<goal>/plan.md` as coherent slices land; create one with the `deepchat-sdd` skill when the
   change is substantial.
2. Inspect the relevant Rust core and NSH UI files above and derive the effective endpoint, auth
   kind, and wire driver for the test model.
3. Add the smallest explicit source changes for the selected path.
4. Verify provider creation, auth handling, and model discovery as affected. For changes to
   request routing or driver behavior, run a real chat turn through `native/deepchat-core/src/llm.rs`
   (a successful model list or connection check does not exercise streaming chat or tool calls).
5. On completion, remove temporary `.sdd` artifacts after extracting any durable non-code fact
   into `docs/requirements/` or `docs/decisions/`.
6. Run:

```bash
cargo xtask fmt --check
cargo xtask locales --check
cargo xtask icons --check
cargo xtask lint
cargo xtask check-boundaries
nsh check apps/desktop-nsh
cargo test -p deepchat-core
```

Run `cargo xtask fmt` to apply formatting, `nsh test apps/desktop-nsh` when provider settings UI
changed, or `cargo xtask ci` for the full verification gate.

## Output Checklist

Report:

- Provider ID and API type.
- Selected path.
- Files changed.
- Wire driver and any DeepChat-specific discovery or auth logic.
- Credential storage location.
- Model metadata source.
- Check strategy and test model.
- Validation commands run.
