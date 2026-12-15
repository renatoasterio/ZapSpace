#!/bin/bash
# Builds the release window and wraps it in ZapSpace.app (target/release/bundle).
#
#   scripts/package-macos.sh            build and assemble
#   scripts/package-macos.sh --install  also copy it to /Applications
#   scripts/package-macos.sh --dmg      also make the disk image people download
#
# A Telegram account is entered without asking for an api_id and an api_hash when the
# build carries the project's own: ZAPSPACE_TELEGRAM_API_ID and ZAPSPACE_TELEGRAM_API_HASH,
# from the environment or from ~/.config/zapspace/telegram-app.env (two lines, NAME=value).
# They are never in the repository. Without them the build asks each user for theirs.
#
# Needs CMake (the calls' sound codec is built with it) and Xcode's `swiftc` (the helper that
# decodes films). Nothing is downloaded (`--offline`). The bundle is signed ad hoc, which is enough to run
# on the machine that built it; giving it to somebody else needs a Developer ID and notarization.
set -euo pipefail
cd "$(dirname "$0")/.."

export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:/opt/homebrew/bin:$PATH"
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
app="target/release/bundle/ZapSpace.app"

# The values of the project's Telegram application, when this machine has them.
telegram_env="${ZAPSPACE_TELEGRAM_ENV:-$HOME/.config/zapspace/telegram-app.env}"
if [ -z "${ZAPSPACE_TELEGRAM_API_ID:-}" ] && [ -f "$telegram_env" ]; then
    ZAPSPACE_TELEGRAM_API_ID=$(sed -n 's/^ZAPSPACE_TELEGRAM_API_ID=//p' "$telegram_env" | head -1 | tr -d '[:space:]"')
    ZAPSPACE_TELEGRAM_API_HASH=$(sed -n 's/^ZAPSPACE_TELEGRAM_API_HASH=//p' "$telegram_env" | head -1 | tr -d '[:space:]"')
    export ZAPSPACE_TELEGRAM_API_ID ZAPSPACE_TELEGRAM_API_HASH
fi
if [[ "${ZAPSPACE_TELEGRAM_API_ID:-}" =~ ^[0-9]+$ && "${ZAPSPACE_TELEGRAM_API_HASH:-}" =~ ^[0-9a-fA-F]{32}$ ]]; then
    echo "Telegram: esta compilação leva os dados do aplicativo; a conta entra só com QR code ou telefone"
else
    echo "Telegram: sem dados do aplicativo nesta compilação; cada conta vai pedir api_id e api_hash"
fi

if [ "${SKIP_BUILD:-0}" != 1 ]; then
    # The symbols are taken out below with the system's `strip`, not by the compiler: on the
    # Mac, Rust's own tool for it (`rust-objcopy`) ships without the library it needs, so the
    # build ends in an alarming warning and a binary that still has every symbol.
    CARGO_PROFILE_RELEASE_STRIP=false cargo build --offline --release -p zapspace-ui -p zapspace-whisper
    scripts/build-film-helper.sh release
fi

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/zapspace-ui "$app/Contents/MacOS/ZapSpace"
strip -x "$app/Contents/MacOS/ZapSpace"
# The helper that plays films inside the window: the app looks for it beside itself.
cp target/release/zapspace-film "$app/Contents/MacOS/zapspace-film"
# And the one that is the camera and the screen of a video call. It carries VP8 (for Telegram)
# only when libvpx was there to link when it was built: `brew install libvpx`.
cp target/release/zapspace-camera "$app/Contents/MacOS/zapspace-camera"
# And the one that converts a video before it is sent.
cp target/release/zapspace-video "$app/Contents/MacOS/zapspace-video"
# And the one that writes down what is said in a sound, with the recognizer of macOS 26 and
# later; on a system before that it is done by the one after it, which is the same that
# does it on Windows and on Linux.
cp target/release/zapspace-transcribe "$app/Contents/MacOS/zapspace-transcribe"
cp target/release/zapspace-whisper "$app/Contents/MacOS/zapspace-whisper"
strip -x "$app/Contents/MacOS/zapspace-whisper"
# And the one that posts the banners. The system takes banners only from an application, so
# this one is a little application of its own, with ZapSpace's name and icon and no Dock icon.
avisos="$app/Contents/Helpers/ZapSpace.app"
mkdir -p "$avisos/Contents/MacOS" "$avisos/Contents/Resources"
cp target/release/zapspace-notify "$avisos/Contents/MacOS/zapspace-notify"

# The icon, in every size the system asks for.
iconset=$(mktemp -d)/ZapSpace.iconset
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" crates/zapspace-ui/assets/icon-1024.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" crates/zapspace-ui/assets/icon-1024.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/ZapSpace.icns"
rm -rf "$(dirname "$iconset")"
cp "$app/Contents/Resources/ZapSpace.icns" "$avisos/Contents/Resources/ZapSpace.icns"

cat > "$avisos/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>ZapSpace</string>
    <key>CFBundleDisplayName</key><string>ZapSpace</string>
    <key>CFBundleIdentifier</key><string>br.com.asoft.zapspace.avisos</string>
    <key>CFBundleExecutable</key><string>zapspace-notify</string>
    <key>CFBundleIconFile</key><string>ZapSpace</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${version}</string>
    <key>CFBundleVersion</key><string>${version}</string>
    <key>LSMinimumSystemVersion</key><string>12.0</string>
    <key>LSUIElement</key><true/>
</dict>
</plist>
PLIST

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>ZapSpace</string>
    <key>CFBundleDisplayName</key><string>ZapSpace</string>
    <key>CFBundleIdentifier</key><string>br.com.asoft.zapspace</string>
    <key>CFBundleExecutable</key><string>ZapSpace</string>
    <key>CFBundleIconFile</key><string>ZapSpace</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${version}</string>
    <key>CFBundleVersion</key><string>${version}</string>
    <key>CFBundleDevelopmentRegion</key><string>pt_BR</string>
    <key>LSMinimumSystemVersion</key><string>12.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.social-networking</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>CFBundleURLTypes</key>
    <array>
        <dict>
            <key>CFBundleURLName</key><string>WhatsApp</string>
            <key>CFBundleURLSchemes</key><array><string>whatsapp</string></array>
        </dict>
        <dict>
            <key>CFBundleURLName</key><string>Telegram</string>
            <key>CFBundleURLSchemes</key><array><string>tg</string></array>
        </dict>
    </array>
    <key>NSCameraUsageDescription</key>
    <string>O ZapSpace usa a câmera apenas durante as ligações de vídeo que você faz ou atende.</string>
    <key>NSMicrophoneUsageDescription</key>
    <string>O ZapSpace usa o microfone só enquanto você grava uma nota de voz ou está em uma ligação.</string>
</dict>
</plist>
PLIST

# Every binary must run on the oldest macOS the bundle promises: macOS refuses to start one
# built for a newer system (error -10825), and a Mac a version behind loses the feature.
for binary in "$app/Contents/MacOS/"* "$avisos/Contents/MacOS/zapspace-notify"; do
    minos=$(vtool -show-build "$binary" | awk '/minos/ { print $2; exit }')
    if [ "$(printf '%s\n12.0\n' "$minos" | sort -V | tail -1)" != 12.0 ]; then
        echo "$binary pede o macOS $minos, acima do 12.0 do pacote" >&2
        exit 1
    fi
done

# What is inside is signed first, then the bundle around it.
codesign --force --sign - "$app/Contents/MacOS/zapspace-film"
codesign --force --sign - "$app/Contents/MacOS/zapspace-camera"
codesign --force --sign - "$app/Contents/MacOS/zapspace-video"
codesign --force --sign - "$app/Contents/MacOS/zapspace-transcribe"
codesign --force --sign - "$app/Contents/MacOS/zapspace-whisper"
codesign --force --sign - "$avisos"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
echo "pronto: $app ($(du -sh "$app" | cut -f1))"

want_install=0
want_dmg=0
for arg in "$@"; do
    case "$arg" in
        --install) want_install=1 ;;
        --dmg) want_dmg=1 ;;
        *) echo "não conheço a opção $arg" >&2; exit 2 ;;
    esac
done

# The disk image of a version: the application and a way to the Applications folder, to
# drag one onto the other. Signed ad hoc like the bundle: the Mac that downloads it asks
# its user before opening it.
if [ "$want_dmg" = 1 ]; then
    dmg="target/release/bundle/ZapSpace-${version}-macos-arm64.dmg"
    stage=$(mktemp -d)
    cp -R "$app" "$stage/ZapSpace.app"
    ln -s /Applications "$stage/Applications"
    rm -f "$dmg"
    hdiutil create -quiet -volname "ZapSpace ${version}" -srcfolder "$stage" -ov -format UDZO "$dmg"
    rm -rf "$stage"
    echo "pronto: $dmg ($(du -sh "$dmg" | cut -f1))"
fi

if [ "$want_install" = 1 ]; then
    if [ -e /Applications/ZapSpace.app ]; then
        echo "já existe /Applications/ZapSpace.app: apague ou mova antes de instalar de novo" >&2
        exit 1
    fi
    cp -R "$app" /Applications/ZapSpace.app
    echo "instalado em /Applications/ZapSpace.app"
fi
