---
name: deepchat-release
description: Prepare and publish DeepChat releases in this repository. Use when Codex needs to bump the app version, update CHANGELOG.md, keep release notes bilingual from v1.0.1 onward with English bullets first and Chinese bullets second, run release checks, create or update versioned release branches such as release/v1.0.1, continue a half-finished release, fast-forward main with the documented release flow, create or push version tags, or clean up release branches after publishing.
---

# DeepChat Release

## Overview

Follow the repository-specific DeepChat release process. Prepare release metadata on `dev`, keep `CHANGELOG.md` concise, and publish through the documented fast-forward flow instead of merge commits on `main`.

## Start With Repo State

Inspect git state before changing anything:

- Check the current branch and working tree.
- Check whether `release/<version>` exists locally or on `origin`.
- Check whether `v<version>` exists locally or on `origin`.

If a local or remote tag already exists on the wrong commit, stop and ask before replacing it.

## Choose The Release Mode

Pick the mode that matches the user's request and current git state:

1. `prepare metadata`
   Update `apps/desktop-nsh/nsh.json`, `CHANGELOG.md`, and the release notes commit on `dev`.
2. `cut release branch`
   Create `release/<version>` from the release-ready commit on `dev` and push it.
3. `update existing release branch`
   Use this when the release branch already exists but metadata changed afterward. Commit on `dev`, move `release/<version>` to the new `dev` commit, and force-push only the disposable release branch.
4. `publish`
   Use this only after the release PR is approved. Fast-forward `main`, create the version tag on the same commit, push the tag, and then delete the temporary release branch.

Use [references/release-checklist.md](references/release-checklist.md) for exact commands.

## Update Release Metadata

When preparing a release on `dev`:

- Update `apps/desktop-nsh/nsh.json` (`version`, plus `build` if incrementing build numbers) as the single application version source of truth. CI fails closed if `apps/desktop-nsh/nsh.json`, `CHANGELOG.md`, and the release tag do not match.
- Add a new `CHANGELOG.md` section at the top.
- Summarize only user-visible or release-relevant changes since the previous tag.
- Prefer deriving the notes from recent commits or the diff since the previous release tag.
- Do not create SDD folders for pure release metadata, branch, tag, or release PR work.

For `v1.0.1` and later, format changelog entries in this order:

```md
## vX.Y.Z (YYYY-MM-DD)
- English bullet
- English bullet
- 中文条目
- 中文条目
```

Use the current local date in `YYYY-MM-DD` form. Preserve older changelog sections unless the user explicitly asks to rewrite them.

## Run Release Checks

After editing release metadata, run these repo-required commands (via `cargo xtask <cmd>`, or `./scripts/x <cmd>` / `scripts\x.cmd <cmd>`):

- `cargo xtask fmt --check` (or `cargo xtask fmt` to apply Rust + Biome formatting)
- `cargo xtask locales --check`
- `cargo xtask icons --check`
- `cargo xtask lint`
- `cargo xtask check-boundaries --check-changelog`
- `nsh check apps/desktop-nsh`

Prefer running `cargo test --workspace` and `nsh test apps/desktop-nsh` (or `cargo xtask ci`) before cutting the release branch when code changed beyond release metadata. Report pre-existing failures separately from the release metadata work.

## NSH Dual-Manifest Release Pipeline & Beta Channel

- The NSH release workflow (`.github/workflows/nsh-release.yml`) triggers automatically on `push: tags: v*.*.*` (and `workflow_dispatch`), runs `cargo xtask release-preflight`, `cargo xtask plugin bundle`, `cargo xtask package`, and `cargo xtask release-assemble` across all 6 platform targets (`macos/windows/linux × x64/arm64`), and assembles dual update manifests:
  - Legacy Electron `latest*.yml` (and `beta*.yml` for prereleases) so existing Electron v1.2.x installs upgrade cleanly.
  - Ed25519-signed NSH `latest.json` + `latest.json.sig` (signed with GitHub Secret `NSH_UPDATER_SIGNING_KEY` matching `apps/desktop-nsh/nsh.json`'s `updater.publicKey`).
- When publishing a prerelease Draft Release on GitHub, `.github/workflows/nsh-beta-channel.yml` automatically syncs `latest.json` and `latest.json.sig` to the rolling `nsh-beta` release feed consumed by users on the Beta update channel.

## Follow Release Branch Policy

- Keep `dev` as the integration branch.
- Treat `release/<version>` as disposable and identical to a commit already on `dev`.
- Never use the GitHub merge button for releases to `main`.
- Never click "Update branch" on the release PR.
- Use `cargo xtask release-ff release/<version> --tag v<version>` to publish after approval (cross-platform: works on Linux, macOS, and Windows).

Read [the release channel rules](../../../docs/rules/release-channels.md) when you need the full repository policy or if the checklist and repo docs ever diverge.

## Common Recovery Case

When the user says something like "the release branch already exists but the tag is not created yet" or "I fixed the changelog after cutting the release branch":

1. Commit the metadata fix on `dev`.
2. Push `dev`.
3. Move `release/<version>` to `HEAD`.
4. Force-push `release/<version>` with `--force-with-lease`.
5. Continue with the existing or updated PR to `main`.
6. After approval, publish and create the tag.

## Response Rules

- Act on the repo when the user wants the release advanced; do not stop at generic advice.
- Tell the user exactly which step of the release flow they are currently in.
- Use concrete versions and dates such as `v1.0.1` and `2026-04-02`.
- Keep commands copy-pastable and repo-specific.
- If checks fail, separate blocking failures from unrelated existing warnings.

## Examples

Activate this skill for requests like:

- "准备发布 1.0.2，更新版本号和 changelog"
- "继续发 1.0.1，release 分支已经有了，还没打 tag"
- "帮我按项目流程把 release/v1.0.3 发出去"
- "检查一下现在离发布 v1.0.4 还差什么"
