#!/bin/sh
# Builds the Debian package of ZapSpace (Ubuntu, Debian, Mint, Pop!_OS) from a release
# build of the window, in the Linux workflow:
#
#   cargo build --release --locked -p zapspace-ui -p zapspace-webcam -p zapspace-whisper
#   packaging/linux/build-deb.sh 0.1.0 target/release target/installer
#
# It installs the window as /usr/bin/zapspace, its entry in the applications menu and
# its icon. The accounts live in ~/.local/share/zapspace and are left where they are
# when the package is removed. Only the window goes in, not the command line tool.
set -eu

version=${1:?version}
source=${2:?folder of the release build}
out=${3:?folder for the package}
arch=$(dpkg --print-architecture)
here=$(cd "$(dirname "$0")" && pwd)

root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT

install -Dm755 "$source/zapspace-ui" "$root/usr/bin/zapspace"
# The camera and the codec of video calls; the window runs it from beside itself.
install -Dm755 "$source/zapspace-webcam" "$root/usr/bin/zapspace-webcam"
# What writes down the audio messages; the window runs it from beside itself too. Its
# speech model is not in the package: the window brings it once, to the user's data folder.
install -Dm755 "$source/zapspace-whisper" "$root/usr/bin/zapspace-whisper"
install -Dm644 "$here/zapspace.desktop" "$root/usr/share/applications/zapspace.desktop"
for size in 32 48 64 128 256 512; do
    install -Dm644 "$here/icons/zapspace-$size.png" \
        "$root/usr/share/icons/hicolor/${size}x${size}/apps/zapspace.png"
done

mkdir -p "$root/DEBIAN"
size_kib=$(du -sk "$root/usr" | cut -f1)
# libdbus (the keyring, the notifications) and ALSA (sound) are linked, and the C++
# library by the helper that writes audio down (whisper.cpp); the window's
# libraries (X11 or Wayland, Vulkan or OpenGL) are loaded when it opens. The keyring
# service keeps the key that opens the accounts; zenity opens the file chooser.
cat > "$root/DEBIAN/control" <<CONTROL
Package: zapspace
Version: $version
Architecture: $arch
Maintainer: Renato Asterio
Installed-Size: $size_kib
Section: net
Priority: optional
Depends: libc6 (>= 2.35), libgcc-s1, libstdc++6, libdbus-1-3, libasound2t64 | libasound2, libxkbcommon0, libegl1 | libvulkan1
Recommends: gnome-keyring | kwalletmanager | keepassxc, zenity | kdialog, xdg-utils, libvulkan1, libwayland-client0, libxkbcommon-x11-0, libxcursor1, libxrandr2, libxi6
Homepage: https://github.com/renatoasterio/ZapSpace
Description: WhatsApp e Telegram, com várias contas, numa janela só
 ZapSpace mantém vários números de WhatsApp e contas do Telegram abertos
 ao mesmo tempo, numa janela leve escrita em Rust. As conversas ficam
 guardadas cifradas neste computador, com a chave no chaveiro da sessão.
CONTROL

# The menus and the icon cache are refreshed by the triggers of desktop-file-utils
# and the icon theme: nothing to do here.
mkdir -p "$out"
deb="$out/zapspace_${version}_${arch}.deb"
dpkg-deb --root-owner-group --build "$root" "$deb"
echo "$deb"
