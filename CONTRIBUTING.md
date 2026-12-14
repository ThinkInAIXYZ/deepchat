# Contributing to DeepChat

We welcome bug reports, fixes, feature proposals, and maintainers.

## Development Process

We use GitHub for issues and pull requests.

- Small fixes can be developed on `dev` after checking basic functionality and startup.
- Major features and refactors should use a short-lived feature branch and merge into `dev` after review.
- External contributors should fork the repository and open pull requests against `dev`.
- Release branches and `main` follow [the release channel rules](./docs/rules/release-channels.md).

## Local Development Setup

1. Install Node.js and pnpm versions allowed by `package.json`; `mise.toml` pins known-good versions.
2. Install the operating-system build tools required by Electron and native dependencies.
3. Install dependencies and the packaged runtime:

   ```bash
   pnpm install
   pnpm run installRuntime
   ```

4. Start the development application:

   ```bash
   pnpm run dev
   ```

Native or runtime source changes may require the repository's preparation step and a local Rust/C++ toolchain. Packaged applications include their required runtime; users should not need to install Rust.

## Contributor Practices

- Keep changes focused and describe the user-visible or maintenance outcome in the pull request.
- Keep native capabilities behind the isolated preload boundary; do not expose credentials or private user data.
- Put user-facing renderer copy through the existing i18n workflow.
- Do not commit generated build output, credentials, tokens, or private user data.

### Provider presets

Use the shipped driver for a new preset. Keep discovery, credential checks and endpoint defaults in
`src/main/provider/`. Include the model ID and the result of a native request in the PR.

If the driver lacks a required capability, submit that capability separately and land it first.
PR Check rejects new presets bundled with changes to the Dim bridge, native host, SDK patches,
source preparation or runtime locks. Keep inference on the native path.

## Code Style and Validation

- Use TypeScript, Vue 3 Composition API, and the repository's existing UI primitives.
- Oxfmt enforces single quotes, no semicolons, and 100-column lines.
- Use Conventional Commits with a subject of at most 50 characters; do not add AI co-author trailers.
- Before review, run:

  ```bash
  pnpm run format
  pnpm run i18n
  pnpm run lint
  pnpm run typecheck
  ```

- Run the smallest relevant main, renderer, or end-to-end test suite and report anything not run.

## Pull Request Process

1. Keep the pull request focused and describe affected behavior or contracts.
2. Include screenshots or GIFs for UI changes.
3. Target `dev` for routine work and obtain maintainer approval before merge.
4. Target `main` only from an approved release branch whose commit is already on `dev`.
5. Link related issues when applicable; do not include secrets or private data.

## Questions

Open an issue with the `question` label for contributor questions.

## License

Contributions are licensed under the project's license.
