#!/bin/bash
# Compiles the film helper (crates/zapspace-ui/helper/film.swift) next to the window's
# binary, where the window looks for it:
#
#   scripts/build-film-helper.sh            into target/debug
#   scripts/build-film-helper.sh release    into target/release
#
# It needs the Swift compiler that comes with Xcode and downloads nothing. Without the
# helper the window still runs, but films cannot be played, only saved.
set -euo pipefail
cd "$(dirname "$0")/.."
profile="${1:-debug}"
mkdir -p "target/$profile"
# The oldest macOS the helpers run on, the same as LSMinimumSystemVersion in the bundle.
# Without it `swiftc` and `clang` take the version of the Mac that builds, and macOS refuses
# to start a helper built on a newer system: the window then has no banners (the script
# runner shows them), no films, no camera and no video to send.
macos_min=12.0
flags=(-swift-version 5 -suppress-warnings -target "$(uname -m)-apple-macos$macos_min")
cflags=(-O2 -mmacosx-version-min="$macos_min")
if [ "$profile" = release ]; then
    flags+=(-O)
fi
xcrun swiftc "${flags[@]}" crates/zapspace-ui/helper/film.swift -o "target/$profile/zapspace-film"
echo "pronto: target/$profile/zapspace-film"
# The pictures of a video call: the camera and the system's H.264, the same way, and VP8
# (for Telegram) with libvpx linked in statically: `brew install libvpx`, or LIBVPX_PREFIX.
# Without libvpx the helper is built with no VP8, and Telegram video calls offer H.264 only.
vpx="${LIBVPX_PREFIX:-/opt/homebrew/opt/libvpx}"
objects="target/$profile/helper-objects"
mkdir -p "$objects"
if [ -f "$vpx/lib/libvpx.a" ] && [ -f "$vpx/include/vpx/vp8cx.h" ]; then
    xcrun clang -c "${cflags[@]}" -I"$vpx/include" crates/zapspace-ui/helper/vp8.c -o "$objects/vp8.o"
    vp8=("$objects/vp8.o" "$vpx/lib/libvpx.a" -lc++)
else
    echo "aviso: sem libvpx em $vpx; o ajudante de câmera fica sem VP8 (brew install libvpx)"
    xcrun clang -c "${cflags[@]}" crates/zapspace-ui/helper/vp8-none.c -o "$objects/vp8-none.o"
    vp8=("$objects/vp8-none.o")
fi
xcrun swiftc "${flags[@]}" -import-objc-header crates/zapspace-ui/helper/vp8.h \
    crates/zapspace-ui/helper/camera.swift "${vp8[@]}" -o "target/$profile/zapspace-camera"
echo "pronto: target/$profile/zapspace-camera ($("target/$profile/zapspace-camera" --abilities))"
# The banners, posted under ZapSpace's own name once it is a bundle.
xcrun swiftc "${flags[@]}" crates/zapspace-ui/helper/notify.swift -o "target/$profile/zapspace-notify"
echo "pronto: target/$profile/zapspace-notify"
# What turns a movie into the MP4 that is sent, as good as the size allows.
xcrun swiftc "${flags[@]}" crates/zapspace-ui/helper/video.swift -o "target/$profile/zapspace-video"
echo "pronto: target/$profile/zapspace-video"
# What writes down what is said in a sound, with the system's own recognizer (macOS 26 and
# later; on an older system it says so and the window offers no transcription).
xcrun swiftc "${flags[@]}" crates/zapspace-ui/helper/transcribe.swift -o "target/$profile/zapspace-transcribe"
echo "pronto: target/$profile/zapspace-transcribe"
