# DeepChat native macOS preview

This is a developer build of the SwiftUI client, not a replacement installer for DeepChat. The
bundle uses the separate `com.wefonk.deepchat.native-dev` identity, and the client uses
`~/Library/Application Support/DeepChat Native Preview`. It does not migrate or open the Electron
profile. Do not point preview builds at your production data.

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

## Text chat smoke check

1. Open **Model Providers** and add a custom OpenAI-compatible provider with its base URL, model ID,
   and API key if required. Use a test provider and a disposable key.
2. Create a **New Chat**, send a short prompt, and verify the user message and assistant reply.
3. Send a longer prompt, stop generation, and verify that the chat can send again.
4. Quit, reopen the app, and select the conversation to verify that history was retained.