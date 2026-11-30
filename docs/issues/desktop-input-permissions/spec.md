# Desktop input permissions

Markdown links and image actions originate in message content. The main process owns the file
grant and the outbound connection respectively. A link inside a registered workspace may open its
preview directly. To open another file, the user selects that exact file in the native picker.
An in-workspace link must cease to work when the workspace is unregistered. File grants and
protocol requests compare canonical paths.

Copy and Save share the public-network download policy used by image caching. DNS resolution and
each redirect are checked at connection time, with the same size and timeout limits as cached
images. Data URLs and cached images keep their existing paths.

Shell permission decisions bind approval to the complete command and shell profile. Native dim
owns active agent consent. The desktop permission service must also require approval for commands
that accept file operands. Provider diagnostics redact known credentials across HTTP encoding
while retaining ordinary messages, correlation IDs and retry information.

On Windows, a Markdown link may address a network share after the user registers that workspace.
This keeps unselected hosts out of file lookup and native picker initialization.

## Dependency compatibility

Hono 4.13.16 supplies the HTTP fixes. The build tools on glob 10 and 13 inspect minimatch's
RegExp matchers. Keep those consumers on minimatch 9 and 10 and apply the upstream expansion
limits in both module formats. Glob 13.0.7 includes the upstream cancellation fix. Glob 10
receives the same fix through pnpm. The lockfile records the patch hashes so a frozen install
applies them. [minimatch fix](https://github.com/isaacs/minimatch/commit/77a0f5c)
and [glob fix](https://github.com/isaacs/node-glob/commit/4682e8c9babee1b385202ede36389634e12076d7).

## Verification

The main and renderer suites cover external file selection and cancellation, workspace
revocation, image actions, command grants, provider errors, import confirmation and IPC.
CommonJS and ESM smoke checks exercise the patched matchers, directory walks and cancellation
through the dependencies resolved by the i18n and Vue test tools.
