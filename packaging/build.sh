#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked -p pulse --bin pulse --example icon
cargo build --release --locked -p pulse-mcp --bin pulse-mcp
app="target/Pulse Native.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" target/Pulse.iconset
target/release/examples/icon target/Pulse.iconset
iconutil -c icns target/Pulse.iconset -o "$app/Contents/Resources/Pulse.icns"
cp packaging/Info.plist "$app/Contents/"
install -m 644 LICENSE "$app/Contents/Resources/LICENSE"
for file in LICENSE NOTICE; do
    install -m 644 "packaging/cpui/$file" "$app/Contents/Resources/cpui-render-$file"
done
install -m 755 target/release/pulse "$app/Contents/MacOS/Pulse"
strip -x "$app/Contents/MacOS/Pulse"
install -m 755 target/release/pulse-mcp "$app/Contents/MacOS/pulse-mcp"
strip -x "$app/Contents/MacOS/pulse-mcp"
codesign --force --sign - "$app/Contents/MacOS/pulse-mcp"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
ditto -c -k --keepParent "$app" target/Pulse-Native-arm64.zip
du -sh "$app/Contents/MacOS/Pulse" "$app" target/Pulse-Native-arm64.zip
