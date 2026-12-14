#!/bin/sh
set -eu

if [ "$(uname -s)" != Darwin ]; then
  printf '%s\n' 'This developer bundle must be built on macOS.' >&2
  exit 1
fi

macos_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
repo_dir=$(CDPATH= cd -- "$macos_dir/../.." && pwd -P)
version=$(/usr/bin/plutil -extract version raw "$repo_dir/package.json")
version=${version%%-*}
if ! printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; then
  printf '%s\n' 'Expected a numeric major.minor.patch DeepChat version.' >&2
  exit 1
fi

minimum_macos=12.0
sdk_version=$(xcrun --sdk macosx --show-sdk-version)

# Reuse DeepChat's pinned dim build, including its provenance checks.
pnpm --dir "$repo_dir" run build:dim-host -- --dev >&2
host_dir="$repo_dir/runtime/dim/native/darwin-$(node -p 'process.arch')"
# Some SwiftPM builds stamp the deployment target as the SDK, opting out of Tahoe styling.
xcrun --sdk macosx swift build --package-path "$macos_dir" --product DeepChatMac \
  -Xswiftc -DDEEPCHAT_BUNDLED_HOST \
  -Xlinker -platform_version -Xlinker macos -Xlinker "$minimum_macos" -Xlinker "$sdk_version" >&2
swift_bin_dir=$(xcrun --sdk macosx swift build --package-path "$macos_dir" --show-bin-path)
app_arch=$(xcrun lipo -archs "$swift_bin_dir/DeepChatMac")
host_arch=$(xcrun lipo -archs "$host_dir/deepchat-dim-host")
if [ "$app_arch" != "$host_arch" ]; then
  printf 'Swift app (%s) and Rust host (%s) architectures do not match.\n' "$app_arch" "$host_arch" >&2
  exit 1
fi

# Each build gets a new output directory, so it never replaces a running app.
output=$(mktemp -d "$macos_dir/.build/dev-app.XXXXXX")
trap 'rm -rf -- "$output"' EXIT
trap 'exit 1' HUP INT TERM
bundle="$output/DeepChat Native Dev.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Helpers" "$bundle/Contents/Resources"
install -m 755 "$swift_bin_dir/DeepChatMac" "$bundle/Contents/MacOS/DeepChatMac"
install -m 755 "$host_dir/deepchat-dim-host" "$bundle/Contents/Helpers/deepchat-dim-host"
cp -R "$host_dir/licenses" "$bundle/Contents/Resources/"
cp "$repo_dir/build/icon.icns" "$bundle/Contents/Resources/"
for res_dir in BrandIcons ACPRegistry ACPRegistryIcons; do
  if [ -d "$macos_dir/Sources/DeepChatMacApp/Resources/$res_dir" ]; then
    cp -R "$macos_dir/Sources/DeepChatMacApp/Resources/$res_dir" "$bundle/Contents/Resources/"
  fi
done
for res_bundle in "$swift_bin_dir"/*.bundle; do
  if [ -d "$res_bundle" ]; then
    cp -R "$res_bundle" "$bundle/Contents/Resources/"
  fi
done
sips -Z 144 "$repo_dir/src/renderer/src/assets/logo-dark.png" \
  --out "$bundle/Contents/Resources/chat-logo.png" >/dev/null
for notice in LICENSE NOTICE DEEPCHAT-NATIVE-NOTICE.txt; do
  cp "$host_dir/$notice" "$bundle/Contents/Resources/"
done
helper="$bundle/Contents/Helpers/deepchat-dim-host"
/usr/bin/codesign --force --sign - "$helper" >&2
host_checksum=$(/usr/bin/shasum -a 256 < "$helper")
host_size=$(/usr/bin/stat -f %z "$helper")
cat > "$bundle/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>DeepChatHostSHA256</key><string>${host_checksum%% *}</string>
  <key>DeepChatHostSize</key><integer>$host_size</integer>
  <key>CFBundleDisplayName</key><string>DeepChat Native Dev</string>
  <key>CFBundleExecutable</key><string>DeepChatMac</string>
  <key>CFBundleIdentifier</key><string>com.wefonk.deepchat.native-dev</string>
  <key>CFBundleIconFile</key><string>icon.icns</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>DeepChat Native Dev</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>$minimum_macos</string>
</dict>
</plist>
EOF

/usr/bin/plutil -lint "$bundle/Contents/Info.plist" >&2
/usr/bin/codesign --force --sign - "$bundle" >&2
/usr/bin/codesign --verify --strict --deep "$bundle"
trap - EXIT HUP INT TERM
printf '%s\n' "$bundle"
