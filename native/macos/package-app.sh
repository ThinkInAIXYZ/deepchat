#!/bin/sh
set -eu

fail() {
  printf '%s\n' "$*" >&2
  exit 1
}

[ "$#" -eq 4 ] || fail 'Usage: package-app.sh verification|distribution VERSION BUILD_VERSION arm64|x86_64|universal'
[ "$(uname -s)" = Darwin ] || fail 'Build the macOS bundle on macOS.'
purpose=$1
version=$2
build_version=$3
architecture=$4
case "$version$build_version" in
  *[!0-9.]*) fail 'Version and build version must be numeric major.minor.patch values.' ;;
esac
for value in "$version" "$build_version"; do
  printf '%s\n' "$value" | grep -Eq '^[1-9][0-9]{0,3}\.(0|[1-9][0-9]?)\.(0|[1-9][0-9]?)$' ||
    fail 'Version and build version must be numeric major.minor.patch values (1–4, 1–2, 1–2 digits).'
done
case "$architecture" in
  arm64) host_targets=darwin-arm64; set -- --arch arm64 ;;
  x86_64) host_targets=darwin-x64; set -- --arch x86_64 ;;
  universal) host_targets='darwin-arm64 darwin-x64'; set -- --arch arm64 --arch x86_64 ;;
  *) fail 'Choose arm64, x86_64, or universal.' ;;
esac
case "$purpose" in
  distribution)
    [ "$architecture" = universal ] || fail 'Distribution requires both macOS architectures.'
    app_name=DeepChat
    bundle_id=com.wefonk.deepchat
    identity=${DEEPCHAT_MAC_CODESIGN_IDENTITY:-}
    team_id=${DEEPCHAT_MAC_TEAM_ID:-}
    case "$identity" in
      ''|-) fail 'Set DEEPCHAT_MAC_CODESIGN_IDENTITY to a Developer ID Application identity.' ;;
    esac
    case "$team_id" in
      *[!A-Z0-9]*) fail 'DEEPCHAT_MAC_TEAM_ID must be a 10-character Apple team ID.' ;;
    esac
    [ "${#team_id}" -eq 10 ] || fail 'DEEPCHAT_MAC_TEAM_ID must be a 10-character Apple team ID.'
    ;;
  verification)
    app_name='DeepChat Native Verification'
    bundle_id=com.wefonk.deepchat.native-verification
    ;;
  *) fail 'Choose verification or distribution explicitly.' ;;
esac

macos_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
repo_dir=$(CDPATH= cd -- "$macos_dir/../.." && pwd -P)
minimum_macos=12.0
sdk_version=$(xcrun --sdk macosx --show-sdk-version)
[ "${sdk_version%%.*}" -ge 26 ] || fail 'Select Xcode 26 or newer to build the native macOS package.'

# The pinned Dim build emits one slice and a checksum manifest per Node architecture.
# Verify before merging the supplied slices or signing (both modify Mach-O bytes).
verify_host() {
  directory=$1
  target=$2
  mach_arch=$3
  manifest="$directory/manifest.json"
  executable="$directory/deepchat-dim-host"
  [ -f "$manifest" ] && [ ! -L "$manifest" ] && [ -f "$executable" ] &&
    [ -x "$executable" ] && [ ! -L "$executable" ] ||
    fail "Build the pinned native host for $target before packaging."
  [ "$(xcrun lipo -archs "$executable")" = "$mach_arch" ] || fail "Incorrect native host architecture for $target."
  [ "$(/usr/bin/plutil -extract target raw "$manifest")" = "$target" ] || fail "Incorrect native host manifest target for $target."
  profile=$(/usr/bin/plutil -extract profile raw "$manifest")
  case "$profile:$purpose" in
    release:*|dev:verification) ;;
    *) fail "Build the release native host for $target before distribution." ;;
  esac
  node --input-type=module - "$manifest" "$repo_dir/resources/dim-native-host-lock.json" <<'JS'
import { readFileSync } from 'node:fs'
import { isDeepStrictEqual } from 'node:util'
const [manifest, lock] = process.argv.slice(2).map((file) => JSON.parse(readFileSync(file, 'utf8')))
for (const field of [
  'sourceRevision', 'cargoLockSha256', 'assemblyPatch', 'extensionPatches',
  'apiVersion', 'storeFormat', 'serverVersion', 'bridgeVersion'
]) {
  if (lock[field] === undefined || !isDeepStrictEqual(manifest[field], lock[field])) {
    console.error(`Native host provenance mismatch (${field}); rebuild the pinned host.`)
    process.exit(1)
  }
}
JS
  expected=$(/usr/bin/plutil -extract sha256 raw "$manifest")
  actual=$(/usr/bin/shasum -a 256 < "$executable")
  [ "${actual%% *}" = "$expected" ] || fail "Native host checksum mismatch for $target."
  [ -s "$directory/LICENSE" ] && [ -s "$directory/NOTICE" ] &&
    [ -s "$directory/DEEPCHAT-NATIVE-NOTICE.txt" ] && [ -d "$directory/licenses" ] ||
    fail "Missing native host notices for $target."
  [ -z "$(find "$directory" -type l -print -quit)" ] || fail "Unexpected symlink in native host files for $target."
  verify_minimum "$executable" "$mach_arch" at-most
}

verify_minimum() {
  xcrun vtool -arch "$2" -show-build "$1" | awk -v expected="$minimum_macos" -v rule="$3" '
    $1 == "platform" && $2 == "MACOS" { macos++ }
    $1 == "minos" && $2 ~ /^[0-9]+\.[0-9]+(\.[0-9]+)?$/ {
      split($2, actual, "."); split(expected, wanted, ".")
      for (i = 1; i <= 3 && actual[i] + 0 == wanted[i] + 0; i++) {}
      if (i == 4 || (rule == "at-most" && actual[i] + 0 < wanted[i] + 0)) matches++
    }
    END { exit !(macos == 1 && matches == 1) }
  ' || fail "Unexpected macOS deployment target for $2: ${1##*/} (expected $3 $minimum_macos)."
}

mkdir -p "$macos_dir/.build"
output=$(mktemp -d "$macos_dir/.build/$purpose-app.XXXXXX")
trap 'rm -rf -- "$output"' EXIT
trap 'exit 1' HUP INT TERM
hosts="$output/host-slices"
mkdir "$hosts"
for target in $host_targets; do
  # Build/prepare may update runtime/dim concurrently. Verify and package the same snapshot.
  source_dir="$repo_dir/runtime/dim/native/$target"
  [ -d "$source_dir" ] && [ ! -L "$source_dir" ] ||
    fail "Build the pinned native host for $target before packaging."
  cp -R "$source_dir" "$hosts/$target"
  case "$target" in
    darwin-arm64) verify_host "$hosts/$target" "$target" arm64 ;;
    darwin-x64) verify_host "$hosts/$target" "$target" x86_64 ;;
  esac
done

# SwiftPM may reuse its release output path across architecture selections.
scratch="$macos_dir/.build/package-$architecture"
# Record the actual SDK to opt in to current macOS styling, not just the minimum OS.
xcrun --sdk macosx swift build --package-path "$macos_dir" --scratch-path "$scratch" \
  --configuration release --product DeepChatMac \
  "$@" -Xlinker -platform_version -Xlinker macos -Xlinker "$minimum_macos" -Xlinker "$sdk_version" >&2
swift_bin_dir=$(xcrun --sdk macosx swift build --package-path "$macos_dir" --scratch-path "$scratch" \
  --configuration release "$@" --show-bin-path)
bundle="$output/$app_name.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Helpers" "$bundle/Contents/Resources"
app="$bundle/Contents/MacOS/DeepChatMac"
helper="$bundle/Contents/Helpers/deepchat-dim-host"
install -m 755 "$swift_bin_dir/DeepChatMac" "$app"
case "$architecture" in
  universal)
    xcrun lipo -create "$hosts/darwin-arm64/deepchat-dim-host" "$hosts/darwin-x64/deepchat-dim-host" -output "$helper"
    chmod 755 "$helper"
    case "$(xcrun lipo -archs "$app")" in
      'x86_64 arm64'|'arm64 x86_64') ;;
      *) fail 'Expected a universal Swift application.' ;;
    esac
    verify_minimum "$app" arm64 exactly
    verify_minimum "$app" x86_64 exactly
    ;;
  *)
    install -m 755 "$hosts/$host_targets/deepchat-dim-host" "$helper"
    [ "$(xcrun lipo -archs "$app")" = "$architecture" ] || fail 'Incorrect Swift application architecture.'
    verify_minimum "$app" "$architecture" exactly
    ;;
esac
for directory in $host_targets; do
  licenses="$bundle/Contents/Resources/Notices/$directory"
  mkdir -p "$licenses"
  cp -R "$hosts/$directory/licenses" "$licenses/"
  for notice in LICENSE NOTICE DEEPCHAT-NATIVE-NOTICE.txt; do
    cp "$hosts/$directory/$notice" "$licenses/"
  done
done
rm -rf -- "$hosts"
cp "$repo_dir/build/icon.icns" "$bundle/Contents/Resources/"
sips -Z 144 "$repo_dir/src/renderer/src/assets/logo-dark.png" \
  --out "$bundle/Contents/Resources/chat-logo.png" >/dev/null
sign_item() {
  if [ "$purpose" = distribution ]; then
    /usr/bin/codesign --force --options runtime --timestamp --sign "$identity" "$1" >&2
  else
    /usr/bin/codesign --force --options runtime --timestamp=none --sign - "$1" >&2
  fi
}
# The universal merge and the helper's own signature both change its bytes.
sign_item "$helper"
host_checksum=$(/usr/bin/shasum -a 256 < "$helper")
host_size=$(/usr/bin/stat -f %z "$helper")
cat > "$bundle/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>DeepChatHostSHA256</key><string>${host_checksum%% *}</string>
  <key>DeepChatHostSize</key><integer>$host_size</integer>
  <key>CFBundleDisplayName</key><string>$app_name</string>
  <key>CFBundleExecutable</key><string>DeepChatMac</string>
  <key>CFBundleIdentifier</key><string>$bundle_id</string>
  <key>CFBundleIconFile</key><string>icon.icns</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>$app_name</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$build_version</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>LSMinimumSystemVersion</key><string>$minimum_macos</string>
</dict>
</plist>
EOF
/usr/bin/plutil -lint "$bundle/Contents/Info.plist" >&2
sign_item "$bundle"

if [ "$purpose" = distribution ]; then
  # Require Developer ID Application from the expected team, not just a valid local signature.
  requirement="=anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$team_id\""
  for item in "$helper" "$bundle"; do
    /usr/bin/codesign --verify --strict --all-architectures --test-requirement "$requirement" "$item"
    for arch in arm64 x86_64; do
      details=$(/usr/bin/codesign --display --architecture "$arch" --verbose=4 "$item" 2>&1)
      if ! printf '%s\n' "$details" | grep -Eq '^Timestamp=[^[:space:]]' ||
         printf '%s\n' "$details" | grep -Eiq '^Timestamp=none[[:space:]]*$'; then
        fail "Developer ID signature is missing its secure timestamp for $arch."
      fi
    done
  done
fi
/usr/bin/codesign --verify --strict --deep --all-architectures "$bundle"
trap - EXIT HUP INT TERM
if [ "$purpose" = distribution ]; then
  printf '%s\n' 'Developer ID candidate only: notarize and staple it before distribution.' >&2
fi
printf '%s\n' "$bundle"
