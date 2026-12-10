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
flags=(-swift-version 5 -suppress-warnings)
if [ "$profile" = release ]; then
    flags+=(-O)
fi
xcrun swiftc "${flags[@]}" crates/zapspace-ui/helper/film.swift -o "target/$profile/zapspace-film"
echo "pronto: target/$profile/zapspace-film"
# The pictures of a video call: the camera and the system's H.264, the same way.
xcrun swiftc "${flags[@]}" crates/zapspace-ui/helper/camera.swift -o "target/$profile/zapspace-camera"
echo "pronto: target/$profile/zapspace-camera"
# The banners, posted under ZapSpace's own name once it is a bundle.
xcrun swiftc "${flags[@]}" crates/zapspace-ui/helper/notify.swift -o "target/$profile/zapspace-notify"
echo "pronto: target/$profile/zapspace-notify"
# What turns a movie into the MP4 that is sent, as good as the size allows.
xcrun swiftc "${flags[@]}" crates/zapspace-ui/helper/video.swift -o "target/$profile/zapspace-video"
echo "pronto: target/$profile/zapspace-video"
