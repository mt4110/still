#!/usr/bin/env bash
set -euo pipefail

[[ $(uname -s) == Darwin ]] || { printf 'This test requires macOS.\n' >&2; exit 1; }
cd "$(dirname "${BASH_SOURCE[0]}")/.."
repo_root=$(pwd -P)
export CARGO_TARGET_DIR="$repo_root/target"
cargo build --locked --features desktop-e2e --example desktop-e2e >&2
fixture=$(mktemp -d "$CARGO_TARGET_DIR/still-desktop-e2e-XXXXXX")
app="$fixture/Still E2E.app"
mkdir -p "$app/Contents/MacOS"
cp "$CARGO_TARGET_DIR/debug/examples/desktop-e2e" "$app/Contents/MacOS/desktop-e2e"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>com.mt4110.still.desktop-e2e</string>
    <key>CFBundleName</key><string>Still E2E</string>
    <key>CFBundleExecutable</key><string>desktop-e2e</string>
    <key>CFBundlePackageType</key><string>APPL</string>
</dict>
</plist>
PLIST
codesign --force --sign - "$app" >&2
codesign --verify --deep --strict "$app"
printf '%s\n' "$fixture"
if [[ ${1:-} == --prepare ]]; then
    exit 0
fi
for arg in "$@"; do
    case "$arg" in
        --system-trash|--native-picker) ;;
        *) printf 'Unrecognized test option: %s\n' "$arg" >&2; exit 2 ;;
    esac
done
/usr/bin/open -n -W "$app" --stdout "$fixture/stdout.log" --stderr "$fixture/stderr.log" --args "$fixture" "$fixture/result.json" "$@"
if [[ ! -e "$fixture/result.json" ]]; then
    cat "$fixture/stderr.log" >&2
    exit 1
fi
cat "$fixture/result.json"
[[ $(/usr/bin/plutil -extract passed raw -o - "$fixture/result.json") == true ]]
