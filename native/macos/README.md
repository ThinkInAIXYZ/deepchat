# DeepChat native macOS preview

This is a developer build of the SwiftUI client, not a replacement installer for DeepChat. The
bundle uses the separate `com.wefonk.deepchat.native-dev` identity, and the client uses
`~/Library/Application Support/DeepChat Native Preview`. It does not migrate or open the Electron
profile. Do not point preview builds at your production data.

## Review the native components

```sh
sdk_version=$(xcrun --sdk macosx --show-sdk-version)
swift run --package-path native/macos \
  -Xlinker -platform_version -Xlinker macos -Xlinker 12.0 -Xlinker "$sdk_version" \
  DeepChatDesignGallery
```

The Gallery uses sample data only. It does not launch the host or open a profile. Use the
sidebar to switch between normal, empty, streaming, stopped, and error examples. The top-right
menu switches between system, light, and dark appearance. On macOS 26 or later, the same menu
can preview the older macOS style. Typing and sending only updates the local sample conversation.

Use Xcode 26 or later for Liquid Glass. The linker options retain the macOS 12 deployment target
while recording the actual SDK version (some SwiftPM builds otherwise report the deployment target
as the SDK version). The Gallery uses the older style on earlier macOS versions or when the system
requests reduced transparency or increased contrast. Reduce Motion disables the springs.

The Gallery keeps native lists, selection, menus and editing rather than importing a whole UI
kit. [Awesome SwiftUI Libraries](https://github.com/Toni77777/awesome-swiftui-libraries) and
[Awesome SwiftUI](https://github.com/onmyway133/awesome-swiftui) are discovery references. Consider
[Settings](https://github.com/sindresorhus/Settings) when multiple preference panes are needed, or
[MarkdownUI 2.4.1](https://github.com/gonzalezreal/swift-markdown-ui/tree/2.4.1) for rich messages
only after reviewing macOS 12 limitations and replacing its default network image providers.
Neither is a Gallery dependency.

## Build and open the app

Use the Node and pnpm versions pinned by the repository, Xcode, and the Rust toolchain pinned by
`native/dim-host/rust-toolchain.toml`. From the repository root:

```sh
pnpm run installRuntime:dim
app=$(sh native/macos/build-dev-app.sh) && open "$app"
```

The script builds the pinned Rust host and the Swift executable, embeds the host in the bundle, and
ad-hoc signs and verifies the result. It prints the absolute path of a new `.app` under
`native/macos/.build/dev-app.*`. Quit the preview before opening another build. Old build folders
are disposable after quitting. This bundle is for the local build architecture only; it is not
universal, Developer ID-signed, or notarized. The minimum deployment target is macOS 12; that does
not substitute for testing on macOS 12 hardware.

To run just the Swift target with a previously built host:

```sh
host="$PWD/native/dim-host/target/debug/deepchat-dim-host"
DEEPCHAT_DIM_HOST="$host" swift run --package-path native/macos DeepChatMac
```

## Assemble a native macOS package candidate

Use Xcode 26 or later. Build the pinned host for each desired architecture on the same DeepChat
revision as the app. In a macOS shell where `node -p process.arch` reports `arm64` or `x64` for the
desired slice:

```sh
pnpm run installRuntime:dim
MACOSX_DEPLOYMENT_TARGET=12.0 pnpm run build:dim-host
```

For a universal package, make both resulting `runtime/dim/native/darwin-{arm64,x64}` directories
available in the packaging checkout. Keep each manifest, executable and notices together. An Intel
slice can come from a separate build machine; Node and the Rust target must match the slice produced.

Once the [Native macOS Verification workflow](../../.github/workflows/native-macos-verification.yml)
is on the repository's default branch, dispatch it from a branch with a full `source-sha`,
`version`, and `build-version`.
It builds and smoke-tests the two release hosts on Apple Silicon and Intel, checks their macOS 12
load commands, and uploads a universal ad-hoc verification ZIP. There are no signing credentials,
Electron packages, published releases, or updates. This does not replace runtime testing on macOS 12.

On Apple Silicon, check release-mode Swift bundle assembly and the embedded host without signing
credentials. This uses a separate bundle identifier and the `DeepChat Native Verification` profile
under Application Support. It is **not** a release artifact:

```sh
app=$(sh native/macos/package-app.sh verification 1.2.0 1.2.0 arm64)
codesign --verify --strict --deep "$app"
```

To assemble a candidate with the production identity, set `DEEPCHAT_MAC_CODESIGN_IDENTITY` to a
Developer ID Application identity available to `codesign` and `DEEPCHAT_MAC_TEAM_ID` to its Apple
team ID. Then run:

```sh
app=$(sh native/macos/package-app.sh distribution 1.2.0 1.2.0 universal)
```

Replace the example version and build number with the intended `CFBundleShortVersionString` and
monotonically increasing `CFBundleVersion`, both in numeric `major.minor.patch` form. Distribution
requires matching release host slices for both architectures, Developer ID signatures for the host
and app, and secure timestamps. It produces an app candidate only; notarization, stapling, installer
and update assets, and Electron profile migration are not performed by this script. Do not publish
or replace an existing DeepChat install with the candidate yet. It still uses the isolated native
preview profile and has no automatic updates.

## Agent smoke check

Use **Settings → Manage Agents…** to create or edit an Agent. The Agent menu at the top of the
sidebar filters history; it does not change the open conversation or the next chat's Agent. In
**New Chat**, choose the Agent and workspace below the composer and the model in its toolbar.
Use **+** beside a workspace in the sidebar to open New Chat with that folder selected, without
creating a conversation until you send. A custom Agent's **Chat Model** setting preselects its model; you can override it for the draft
without changing the preset or an existing conversation. Press Return or **Send** to create the conversation and submit the first message. Shift-Return
inserts a line break. Edits to an Agent's instructions apply to new conversations. Disabling an
Agent blocks new conversations without removing or changing existing ones.

Use **Settings → MCP Servers…** to view the global servers configured in this native profile.
The list shows each server ID, user or plugin source, transport, and configured enablement. A plugin
entry takes precedence over a user entry with the same ID. **Refresh** rereads the configuration
without connecting to a server.

Use **Settings → Manage Workspaces…** to add a folder. In its actions menu, choose **Set as Default
Workspace** to use it for new chats, or **Clear Default Workspace** to return to the private workspace.
Archiving a folder hides its shortcut until you restore it. Forgetting it removes the shortcut and
keeps the folder and its chats. Either action clears the preference if the folder was the default.
Existing chats keep their working directories.

In **New Chat**, **Use Default Workspace** follows the current preference. Choose **Use Private
Workspace**, **Choose Folder…**, or a listed folder to set the workspace for this Agent's draft. That
choice survives a restart and a change of default. Sending checks the selected folder again. If it has
moved, been replaced, or become unavailable, choose a workspace to continue with the draft. To inspect
files, use **Choose Folder…** in the file browser. Model tool permissions are managed separately.

In **New Chat**, open **Options** and turn on **Allow Agent to Ask Questions** to let the Agent pause for structured
input. Questions open above the composer. Collapse the panel to continue looking through the
conversation, then reopen it to finish the answers and choose **Confirm**. Use **Stop** to cancel the
request. This mode does not enable file, shell, or network tools.

If a tool waits for permission, the panel above the composer shows the current request. Use **Deny**
to decline that request, or **Stop** to interrupt the turn. This preview does not grant permission
from the panel or replay approvals from history.

While a reply is generating, type a follow-up and press Return or Tab in the editor, or choose
**Queue Message**. The stop button remains available beside it. The queued list is separate from
the transcript. Removing a waiting item does not stop the current reply. Use the pencil button
on the last eligible waiting text message to edit it in place, then choose **Save** or **Cancel**.
Once it starts, it can no longer be replaced. If the app cannot confirm the edit, it keeps a copy
separate from the composer. **Check Edit Status** checks for the receipt without resending, and
**Discard Saved Edit…** discards only the local copy. When available, estimated context usage
appears below the composer and updates after replies.

In an idle conversation, send `/compact` on its own to summarize earlier context without adding
another chat message. Wait for any queued messages first. Use **Stop** to interrupt compaction.
If the app cannot confirm the command started, it keeps the draft and does not resend it.

If a text send or queue request loses its acknowledgment, the app keeps the conversation draft
and checks whether the host accepted it. **Check Status** checks again without sending. A queue
receipt confirms only that the message was accepted, not that a reply has started. If status
remains unknown, review the conversation before choosing **Unlock Draft…**; unlocking does not
resend anything. The pending status survives reopening the app. In **New Chat**, this applies
once the app confirms which conversation it created. If creation cannot be confirmed, the Agent
keeps its draft and no message is sent, even if the host created an empty conversation. Attachments
do not use this check.

For eligible text messages, **Edit in New Chat…** keeps the earlier history and puts the selected
prompt in a draft. **Retry in New Chat…** starts from the original prompt for an eligible completed
reply. Neither action changes the original chat or sends anything without an explicit **Send**.
**Branch to New Chat** instead keeps history through an eligible completed reply and opens a new
conversation with an empty composer. The first version supports replies to a single plain-text
message without tool calls. The original chat and its draft stay intact, and the new chat does
not send anything. If the result is uncertain, check the conversation list before trying again.

**Edit & Replace…** and **Regenerate in This Chat…** work in the same idle chat for eligible
plain-text turns. **Replace History** removes the selected turn and later messages from the visible
history without calling the model. Review the result, then choose **Send Edited Message** or
**Regenerate** to send. The ordinary composer draft stays unchanged. If either step is not confirmed,
use **Check Status**; the app does not resend a replacement after a lost acknowledgment or restart.
A profile that has prepared a history replacement requires a compatible native host. Older hosts and
legacy archive tools will refuse it; do not use them to reopen or convert that profile.

If the model accepts images, enable **Model Supports Image Input** in **Model Providers** and enter
its actual **Model Context Window**. Reselect the model in an existing chat to adopt those settings.
Use **+** or drag a file from Finder into either composer. Attach one local UTF-8 plain-text or
Markdown file (up to 8 KiB), or one JPEG or PNG when the model supports images. Click the filename to preview the in-memory
copy. Remove it before choosing a replacement. You can send it with or without a caption.
Sending shares the contents with the model and keeps them in the conversation's context. The
native transcript shows an attachment indicator, not the original content.

In **New Chat** or an idle chat, type `/` or `/skill` on the last line of the composer and choose
**Attach Skill…**. Select a local `SKILL.md` (UTF-8, up to 8 KiB), review the text, and confirm.
This replaces only the command line with a removable attachment. Sending shares the reviewed
copy with the model and keeps it in the conversation's context. This does not discover or install
skills, run scripts, open referenced files, or grant tools. A skill cannot be sent with another
attachment or queued while a reply is running. An unsent skill snapshot is not saved when you
quit. The transcript only shows **Skill attached**. If sending could not be confirmed, check the
conversation before sending again; the app does not retry it.

Use **Show Workspace Files** to open the right sidebar and explicitly choose a local directory
to browse. Expand folders and preview a text file, then choose **Attach Text to Draft** if you
want to send a snapshot. Choosing a folder to browse does not grant the model file access.

## Text chat smoke check

1. Open **Model Providers** and add a custom OpenAI-compatible provider with its base URL, model ID,
   and API key if required. Use a test provider and a disposable key.
2. Create a **New Chat**, send a short prompt, and verify the user message and assistant reply.
3. Send a longer prompt, stop generation, and verify that the chat can send again.
4. Quit, reopen the app, and select the conversation to verify that history was retained.

To exercise the real host without opening the preview profile, run:

```sh
DEEPCHAT_DIM_HOST="$PWD/native/dim-host/target/debug/deepchat-dim-host" \
  swift test --package-path native/macos
```

The integration test uses a temporary profile and a local fixture model, not a real account.