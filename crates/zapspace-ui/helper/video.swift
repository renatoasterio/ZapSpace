// zapspace-video: turns a movie into the MP4 that is sent, as good as the size allows.
//
//   zapspace-video --source <file> --output <file.mp4> --bytes <most bytes>
//                  [--start <seconds> --duration <seconds>]
//
// The system's ready-made conversions (`avconvert`'s presets) each have one fixed quality,
// so a movie a little too long for one falls to the next, down to a small blurred picture
// in which nothing written can be read. Here the number of bits is worked out from the
// length of the movie and the size it may have, and the picture is as large as those bits
// can draw well: H.264 (High) and AAC, at most 30 pictures a second, upright, and without
// anything the camera wrote about where and when it was filmed.
//
// Says nothing when it works. When it does not, one line of why on the standard error and
// a status that is not zero: 2 for a movie that cannot be made to fit, 1 for the rest.

import AVFoundation
import Foundation

/// Where the movie is made, before it is moved to where it was asked for: a folder of this
/// run's own, since the system leaves working files beside what it writes.
let scratch = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent(
    "zapspace-video-\(UUID().uuidString)", isDirectory: true)
let made = scratch.appendingPathComponent("v.mp4")

func fail(_ why: String, status: Int32 = 1) -> Never {
    try? FileManager.default.removeItem(at: scratch)
    FileHandle.standardError.write((why + "\n").data(using: .utf8)!)
    exit(status)
}

var source: String?
var output: String?
var most: Int64 = 0
var start: Double = 0
var length: Double?
var args = CommandLine.arguments.dropFirst().makeIterator()
while let arg = args.next() {
    guard let value = args.next() else {
        fail("missing value")
    }
    switch arg {
    case "--source": source = value
    case "--output": output = value
    case "--bytes": most = Int64(value) ?? 0
    case "--start": start = Double(value) ?? 0
    case "--duration": length = Double(value)
    default: fail("unknown option")
    }
}
guard let source = source, let output = output, most > 0 else {
    fail("usage: zapspace-video --source <file> --output <file.mp4> --bytes <n> [--start <s> --duration <s>]")
}

let asset = AVURLAsset(url: URL(fileURLWithPath: source))
guard let picture = asset.tracks(withMediaType: .video).first else {
    fail("not a movie")
}
let sound = asset.tracks(withMediaType: .audio).first

let whole = asset.duration.seconds
guard whole.isFinite, whole > 0 else {
    fail("a movie of no length")
}
let from = min(max(start, 0), whole)
let seconds = min(length ?? whole, whole - from)
guard seconds > 0 else {
    fail("nothing in that stretch")
}
let span = CMTimeRange(
    start: CMTime(seconds: from, preferredTimescale: 600), duration: CMTime(seconds: seconds, preferredTimescale: 600))

// The picture as it is seen: a telephone held upright films it lying down and says so.
let seen = picture.naturalSize.applying(picture.preferredTransform)
let (wide, high) = (abs(seen.width), abs(seen.height))
guard wide >= 2, high >= 2 else {
    fail("a movie of no size")
}
let rate = Double(min(max(picture.nominalFrameRate, 1), 30))

/// The picture no larger than `side` on its longer side, never larger than it is, in even numbers.
func fitted(_ side: Double) -> (Int, Int) {
    let scale = min(1, side / max(wide, high))
    func even(_ value: Double) -> Int {
        max(2, Int((value * scale / 2).rounded()) * 2)
    }
    return (even(wide), even(high))
}

/// Fewer bits than this for each point of each picture and the picture breaks up: a
/// smaller one, with the same bits, shows more.
let leastPerPoint = 0.025
/// More than this is not seen.
let mostPerPoint = 0.17

struct Plan {
    let width: Int
    let height: Int
    let pictureBits: Int
    let soundBits: Int
}

/// What to make with `bits` a second in all.
func plan(_ bits: Double) -> Plan {
    let soundBits = sound == nil ? 0 : (bits < 500_000 ? 64_000 : 96_000)
    let left = max(bits - Double(soundBits), 60_000)
    var chosen = fitted(640)
    for side in [1920.0, 1280.0, 960.0, 640.0] {
        let size = fitted(side)
        chosen = size
        if left >= Double(size.0 * size.1) * rate * leastPerPoint {
            break
        }
    }
    let ceiling = Double(chosen.0 * chosen.1) * rate * mostPerPoint
    return Plan(width: chosen.0, height: chosen.1, pictureBits: Int(min(left, ceiling)), soundBits: soundBits)
}

/// Writes the movie once, to that plan. `nil` when it worked, or why it did not.
func write(_ plan: Plan) -> String? {
    try? FileManager.default.removeItem(at: made)
    guard let reader = try? AVAssetReader(asset: asset), let writer = try? AVAssetWriter(outputURL: made, fileType: .mp4)
    else {
        return "the movie could not be opened"
    }
    reader.timeRange = span
    writer.shouldOptimizeForNetworkUse = true

    // Drawn upright and at an even pace by the system; made smaller by the writer.
    let composition = AVMutableVideoComposition(propertiesOf: asset)
    composition.frameDuration = CMTime(value: 1, timescale: CMTimeScale(rate.rounded()))
    // Or the pace is the source's own, whatever is asked for above.
    composition.sourceTrackIDForFrameTiming = kCMPersistentTrackID_Invalid
    let pictures = AVAssetReaderVideoCompositionOutput(
        videoTracks: [picture],
        videoSettings: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange])
    pictures.videoComposition = composition
    pictures.alwaysCopiesSampleData = false
    guard reader.canAdd(pictures) else {
        return "the pictures cannot be read"
    }
    reader.add(pictures)
    let drawn = AVAssetWriterInput(
        mediaType: .video,
        outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: plan.width,
            AVVideoHeightKey: plan.height,
            AVVideoScalingModeKey: AVVideoScalingModeResizeAspect,
            AVVideoCompressionPropertiesKey: [
                AVVideoAverageBitRateKey: plan.pictureBits,
                AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
                AVVideoExpectedSourceFrameRateKey: Int(rate.rounded()),
                AVVideoMaxKeyFrameIntervalDurationKey: 4,
            ] as [String: Any],
        ])
    drawn.expectsMediaDataInRealTime = false
    guard writer.canAdd(drawn) else {
        return "the pictures cannot be written"
    }
    writer.add(drawn)

    var pairs: [(AVAssetReaderOutput, AVAssetWriterInput)] = [(pictures, drawn)]
    if let sound = sound {
        let heard = AVAssetReaderAudioMixOutput(
            audioTracks: [sound],
            audioSettings: [
                AVFormatIDKey: kAudioFormatLinearPCM,
                AVSampleRateKey: 44_100,
                AVNumberOfChannelsKey: 2,
                AVLinearPCMBitDepthKey: 16,
                AVLinearPCMIsFloatKey: false,
                AVLinearPCMIsBigEndianKey: false,
                AVLinearPCMIsNonInterleaved: false,
            ])
        heard.alwaysCopiesSampleData = false
        let sung = AVAssetWriterInput(
            mediaType: .audio,
            outputSettings: [
                AVFormatIDKey: kAudioFormatMPEG4AAC,
                AVSampleRateKey: 44_100,
                AVNumberOfChannelsKey: 2,
                AVEncoderBitRateKey: plan.soundBits,
            ])
        sung.expectsMediaDataInRealTime = false
        if reader.canAdd(heard), writer.canAdd(sung) {
            reader.add(heard)
            writer.add(sung)
            pairs.append((heard, sung))
        }
    }

    guard reader.startReading() else {
        return reader.error?.localizedDescription ?? "the movie cannot be read"
    }
    guard writer.startWriting() else {
        return writer.error?.localizedDescription ?? "the movie cannot be written"
    }
    writer.startSession(atSourceTime: span.start)

    let done = DispatchGroup()
    for (index, (taken, given)) in pairs.enumerated() {
        done.enter()
        given.requestMediaDataWhenReady(on: DispatchQueue(label: "zapspace.video.\(index)")) {
            while given.isReadyForMoreMediaData {
                guard reader.status == .reading, let sample = taken.copyNextSampleBuffer(), given.append(sample) else {
                    given.markAsFinished()
                    done.leave()
                    return
                }
            }
        }
    }
    done.wait()
    if reader.status == .failed {
        writer.cancelWriting()
        return reader.error?.localizedDescription ?? "the movie stopped being readable"
    }
    let closed = DispatchSemaphore(value: 0)
    writer.finishWriting { closed.signal() }
    closed.wait()
    if writer.status != .completed {
        return writer.error?.localizedDescription ?? "the movie could not be finished"
    }
    return nil
}

func size() -> Int64 {
    let attributes = try? FileManager.default.attributesOfItem(atPath: made.path)
    return (attributes?[.size] as? NSNumber)?.int64Value ?? 0
}

// The encoder is asked for an average and may go over it: a little is left for that and for
// what the file itself weighs, and when it still went over, it is made again with less.
do {
    try FileManager.default.createDirectory(
        at: scratch, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
} catch {
    fail("no folder to work in")
}
var bits = Double(most) * 8 / seconds * 0.92
for attempt in 0..<4 {
    if let why = write(plan(bits)) {
        fail(why)
    }
    let weighs = size()
    if weighs > 0, weighs <= most {
        let target = URL(fileURLWithPath: output)
        try? FileManager.default.removeItem(at: target)
        do {
            try FileManager.default.moveItem(at: made, to: target)
        } catch {
            fail("the movie could not be put where it was asked for")
        }
        try? FileManager.default.removeItem(at: scratch)
        exit(0)
    }
    if weighs == 0 || attempt == 3 || bits < 120_000 {
        break
    }
    bits *= min(0.9, Double(most) / Double(weighs) * 0.95)
}
fail("too long to fit", status: 2)
