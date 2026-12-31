# Vendored Dim Patches Policy

`native/dim/` contains an allowlisted, MIT-licensed subset of upstream
`https://github.com/arcships/dim` crates (the harness engine and reusable leaf
crates only — never `dim-app-server`, `dim-cli`, `dim-acp`, `dimcode`, or web
assets).

## Zero-Unrecorded-Edits Policy

1. **Never make ad-hoc edits inside `native/dim/crates/` without a matching patch.**
   Every deviation from the pinned upstream commit recorded in `native/dim/UPSTREAM.json`
   MUST be captured as a numbered unified diff in `native/dim/patches/` (e.g.
   `0001-<description>.patch`) and listed in `UPSTREAM.json`'s `"patches"` array.
2. **Keep patches minimal and upstream-first.**
   Product-specific behavior belongs in DeepChat crates (`native/deepchat-core`)
   via Dim's public host-port traits (`TimelineStore`, `ToolProvider`,
   `ResolveModelConnection`, `LoadPrompt`, `PrepareContext`, etc.). Only put
   build/workspace isolation fixes or urgent upstream bugfixes in `patches/`,
   and drop patches as soon as upstream incorporates them.
3. **Deterministic sync & verification.**
   All files under `native/dim/` are SHA-256 indexed in `native/dim/UPSTREAM.json`.
   When bumping Dim, re-extract the allowlisted crates at the target commit,
   strip the `dim-app-server`-dependent `tests/` directories listed in
   `UPSTREAM.json`'s `"strippedTests"`, apply `patches/*.patch` in lexical order,
   and regenerate `UPSTREAM.json`.
