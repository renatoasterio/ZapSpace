// zapspace-film: plays one film with the system's own decoder and hands the pictures over.
//
//   zapspace-film <file> <max-width> <max-height> [--mute] [--from <milliseconds>]
//
// The window runs it once for each film on show. The sound goes straight to the speakers,
// in step with the pictures; each picture is written to the standard output as a header of
// five little-endian u32 (the mark "ZFLM", width, height, where the film is and how long it
// is, both in milliseconds) followed by width x height pixels of four bytes, blue first.
// A header with no width says the film came to its end.
//
// One byte at a time is read from the standard input: p pauses, r resumes, m mutes,
// u unmutes, q leaves, and s, followed by four bytes (a little-endian u32 of
// milliseconds), goes to that point of the film; v, followed by four bytes (a little-endian
// u32 of hundredths: 150 is one and a half times), sets how fast it plays. When the input closes (the window went away) it leaves too, so a
// film never plays on with nobody to show it to.
//
// It opens no window, reads the one file it is given and writes nowhere but its output.

import AVFoundation
import CoreVideo
import Foundation

signal(SIGPIPE, SIG_IGN)

let arguments = CommandLine.arguments
guard arguments.count >= 4, let roomWide = Double(arguments[2]), let roomHigh = Double(arguments[3]),
    roomWide >= 2, roomHigh >= 2
else {
    exit(2)
}
let asset = AVURLAsset(url: URL(fileURLWithPath: arguments[1]))
guard let track = asset.tracks(withMediaType: .video).first else {
    exit(3)
}

// The composition turns the pictures the way the film says they go (a phone held upright).
let composition = AVMutableVideoComposition(propertiesOf: asset)
let whole = composition.renderSize
guard whole.width >= 1, whole.height >= 1 else {
    exit(3)
}
let shrink = min(1.0, min(roomWide / Double(whole.width), roomHigh / Double(whole.height)))
let wide = max(2, Int((Double(whole.width) * shrink).rounded()) & ~1)
let high = max(2, Int((Double(whole.height) * shrink).rounded()) & ~1)
_ = track

let output = AVPlayerItemVideoOutput(pixelBufferAttributes: [
    kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
    kCVPixelBufferWidthKey as String: wide,
    kCVPixelBufferHeightKey as String: high,
])
let item = AVPlayerItem(asset: asset)
item.videoComposition = composition
item.add(output)
let player = AVPlayer(playerItem: item)
player.isMuted = arguments.contains("--mute")
player.actionAtItemEnd = .pause
// Played faster, the voices stay as high as they were.
item.audioTimePitchAlgorithm = .timeDomain
// How fast it plays: 1 is as it was made.
var speed: Float = 1.0

let seconds = CMTimeGetSeconds(asset.duration)
let lasts = UInt32(max(0, min(seconds.isFinite ? seconds * 1000 : 0, 4_000_000_000)))

func put(_ bytes: UnsafeRawBufferPointer) {
    var sent = 0
    while sent < bytes.count {
        let wrote = write(STDOUT_FILENO, bytes.baseAddress! + sent, bytes.count - sent)
        if wrote <= 0 {
            // Nobody is reading any more.
            exit(0)
        }
        sent += wrote
    }
}

func header(_ width: Int, _ height: Int, _ at: CMTime) {
    let now = CMTimeGetSeconds(at)
    let words: [UInt32] = [
        0x4D4C_465A,  // "ZFLM"
        UInt32(width), UInt32(height),
        UInt32(max(0, min(now.isFinite ? now * 1000 : 0, 4_000_000_000))),
        lasts,
    ]
    words.withUnsafeBytes { put($0) }
}

var row = [UInt8](repeating: 0, count: wide * 4)

func hand(_ picture: CVPixelBuffer, _ at: CMTime) {
    CVPixelBufferLockBaseAddress(picture, .readOnly)
    defer { CVPixelBufferUnlockBaseAddress(picture, .readOnly) }
    guard let base = CVPixelBufferGetBaseAddress(picture),
        CVPixelBufferGetWidth(picture) == wide, CVPixelBufferGetHeight(picture) == high
    else {
        return
    }
    let stride = CVPixelBufferGetBytesPerRow(picture)
    header(wide, high, at)
    if stride == wide * 4 {
        put(UnsafeRawBufferPointer(start: base, count: stride * high))
    } else {
        // The rows come padded: only the pixels go.
        for line in 0..<high {
            put(UnsafeRawBufferPointer(start: base + line * stride, count: wide * 4))
        }
    }
}

/// Goes to a point of the film, exactly: the picture of that moment comes even while held.
func go(_ millis: UInt32) {
    let to = CMTime(value: CMTimeValue(min(millis, lasts)), timescale: 1000)
    stoodSince = nil
    player.seek(to: to, toleranceBefore: .zero, toleranceAfter: .zero)
}

// Held by an order, where the film stood at the last look, and since when it stands there.
var held = false
var stoodAt = CMTime.invalid
var stoodSince: DispatchTime? = nil

let clock = DispatchSource.makeTimerSource(queue: .main)
clock.schedule(deadline: .now(), repeating: .milliseconds(16))
clock.setEventHandler {
    if item.status == .failed {
        exit(4)
    }
    let at = item.currentTime()
    if output.hasNewPixelBuffer(forItemTime: at),
        let picture = output.copyPixelBuffer(forItemTime: at, itemTimeForDisplay: nil)
    {
        hand(picture, at)
    }
    // The end, by the clock of the film: the notice of it does not always come to a
    // program with no window, and the clock may stop a little short of the whole length.
    let whole = asset.duration
    guard whole.isNumeric, !held else {
        stoodSince = nil
        return
    }
    if CMTimeCompare(at, whole) >= 0 {
        header(0, 0, at)
        exit(0)
    }
    if CMTimeCompare(at, stoodAt) != 0 {
        stoodAt = at
        stoodSince = nil
    } else if CMTimeGetSeconds(CMTimeSubtract(whole, at)) < 0.5 {
        let now = DispatchTime.now()
        if let since = stoodSince {
            if now.uptimeNanoseconds - since.uptimeNanoseconds > 200_000_000 {
                header(0, 0, whole)
                exit(0)
            }
        } else {
            stoodSince = now
        }
    }
}
clock.resume()

// No queue is named: the notice is handled where it is posted. Naming the main operation
// queue would wait for a run loop this program does not have, and stop everything.
NotificationCenter.default.addObserver(forName: .AVPlayerItemDidPlayToEndTime, object: item, queue: nil) { _ in
    header(0, 0, item.currentTime())
    exit(0)
}
NotificationCenter.default.addObserver(forName: .AVPlayerItemFailedToPlayToEndTime, object: item, queue: nil) { _ in
    exit(4)
}

Thread.detachNewThread {
    var byte: UInt8 = 0
    while read(STDIN_FILENO, &byte, 1) == 1 {
        let asked = byte
        DispatchQueue.main.async {
            switch asked {
            case UInt8(ascii: "p"):
                held = true
                player.pause()
            case UInt8(ascii: "r"):
                held = false
                player.rate = speed
            case UInt8(ascii: "m"): player.isMuted = true
            case UInt8(ascii: "u"): player.isMuted = false
            case UInt8(ascii: "q"): exit(0)
            default: break
            }
        }
        if asked == UInt8(ascii: "s") || asked == UInt8(ascii: "v") {
            var to = [UInt8](repeating: 0, count: 4)
            var got = 0
            while got < 4 {
                let count = read(STDIN_FILENO, &to[got], 4 - got)
                if count <= 0 {
                    exit(0)
                }
                got += count
            }
            let number = UInt32(to[0]) | UInt32(to[1]) << 8 | UInt32(to[2]) << 16 | UInt32(to[3]) << 24
            if asked == UInt8(ascii: "s") {
                DispatchQueue.main.async { go(number) }
            } else {
                DispatchQueue.main.async {
                    speed = Float(min(max(number, 25), 400)) / 100
                    // Setting the rate of one that is held would let it go.
                    if !held {
                        player.rate = speed
                    }
                }
            }
        }
    }
    exit(0)
}

if let flag = arguments.firstIndex(of: "--from"), flag + 1 < arguments.count, let millis = UInt32(arguments[flag + 1]) {
    go(millis)
}
player.play()
dispatchMain()
