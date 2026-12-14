// zapspace-camera: the pictures of a video call, with the system's own camera and codec.
//
//   zapspace-camera [--pretend]
//   zapspace-camera --abilities     writes "vp8=1" (or "vp8=0") and leaves
//
// The window runs it once for each video call. It does two things that have nothing to do
// with each other but live and die together:
//
//   - it opens the camera, encodes what it sees as H.264 (baseline, no reordering, a whole
//     picture every few seconds or when asked) and writes each encoded picture out, with a
//     small copy of the raw picture for the user to see themselves;
//   - it decodes the H.264 pictures of the other side it is given and writes them out raw.
//
// What it writes to the standard output is a header of five little-endian u32 (the mark
// "ZCAM", a kind, and three numbers) followed by what the kind says:
//
//   1  an encoded picture of the camera: its length, 1 when it is a whole picture, 0;
//      then that many bytes, an Annex-B access unit (parameter sets before a whole picture)
//   2  a picture of the other side: width, height, quarter turns (and, from the ninth bit
//      up, which place of a group call it is of); then the pixels, blue first
//   3  a picture of the camera, small and mirrored: width, height, 0; then the pixels
//   4  a notice: 1 the camera may not be used, 2 there is no camera, 3 the decoder needs
//      a whole picture from the other side, 4 the encoder could not be made
//   5  a picture of the camera, whole and not mirrored: width, height, 0; then the pixels.
//      Only after R 1, for a caller that encodes it with another codec
//   6  an encoded picture of the camera in VP8 (after F 1): its length, 1 when it is a
//      whole picture, when it was taken (90 kHz); then that many bytes, one VP8 frame
//
// What it reads from the standard input is one byte and a little-endian u32 length, then:
//
//   D  one byte (quarter turns in its two low bits, the place of a group call above them)
//      and an Annex-B access unit of the other side
//   E  the same as D for a VP8 frame of the other side
//   X  one byte: the place of a group call whose pictures stopped; its decoders are let go
//   F  one byte: the camera's pictures are encoded in H.264 (0, the default) or VP8 (1)
//   K  nothing: the next picture of the camera is to be a whole one
//   C  one byte: 1 opens the camera, 0 closes it (its light goes out)
//   R  one byte: 1 writes every picture of the camera out whole too (kind 5), 0 stops
//   Q  nothing: leave
//
// When the input closes (the window went away) it leaves too: the camera never stays open
// with nobody to show it to. With --pretend the camera is never touched: the pictures are
// made up, and go through the same encoder.
//
// VP8 is for the calls of services whose apps may have no H.264 (Telegram): libvpx, linked
// in statically through vp8.c. A helper built without libvpx (vp8-none.c) says vp8=0.
//
// It opens no window, reads no file and writes nowhere but its output.

import AVFoundation
import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox

signal(SIGPIPE, SIG_IGN)

if CommandLine.arguments.contains("--abilities") {
    print("vp8=\(zs_vp8_available())")
    exit(0)
}

let pretend = CommandLine.arguments.contains("--pretend")
let mark: UInt32 = 0x4D41_435A
let outLock = NSLock()

func writeAll(_ bytes: UnsafeRawBufferPointer) {
    var done = 0
    while done < bytes.count {
        let wrote = write(1, bytes.baseAddress! + done, bytes.count - done)
        if wrote < 0 && errno == EINTR {
            continue
        }
        if wrote <= 0 {
            // Nobody reads any more.
            exit(0)
        }
        done += wrote
    }
}

func send(_ kind: UInt32, _ a: UInt32, _ b: UInt32, _ c: UInt32, _ payload: UnsafeRawBufferPointer?) {
    let header = [mark, kind, a, b, c].map { $0.littleEndian }
    outLock.lock()
    header.withUnsafeBytes { writeAll($0) }
    if let payload, payload.count > 0 {
        writeAll(payload)
    }
    outLock.unlock()
}

func notice(_ code: UInt32) {
    send(4, code, 0, 0, nil)
}

/// Writes a picture out raw, no wider than `most`, mirrored when it is the user's own.
func show(_ image: CVPixelBuffer, kind: UInt32, turns: UInt32, most: Int, mirrored: Bool) {
    guard CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_32BGRA else {
        return
    }
    CVPixelBufferLockBaseAddress(image, .readOnly)
    defer { CVPixelBufferUnlockBaseAddress(image, .readOnly) }
    guard let base = CVPixelBufferGetBaseAddress(image) else {
        return
    }
    let (wide, high) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image))
    let stride = CVPixelBufferGetBytesPerRow(image)
    guard wide >= 2, high >= 2 else {
        return
    }
    let step = max(1, (wide + most - 1) / most)
    let (outWide, outHigh) = (wide / step, high / step)
    var pixels = [UInt8](repeating: 0, count: outWide * outHigh * 4)
    let source = base.assumingMemoryBound(to: UInt8.self)
    pixels.withUnsafeMutableBufferPointer { target in
        for y in 0..<outHigh {
            let row = source + (y * step) * stride
            let line = target.baseAddress! + y * outWide * 4
            for x in 0..<outWide {
                let from = row + (mirrored ? (outWide - 1 - x) : x) * step * 4
                let to = line + x * 4
                to[0] = from[0]
                to[1] = from[1]
                to[2] = from[2]
                to[3] = 255
            }
        }
    }
    pixels.withUnsafeBytes { send(kind, UInt32(outWide), UInt32(outHigh), turns, $0) }
}

// ---------------------------------------------------------------------------
// The camera's pictures, encoded
// ---------------------------------------------------------------------------

final class Encoder {
    private var session: VTCompressionSession?
    private var size: (Int, Int) = (0, 0)
    private var whole = true
    private var failed = false
    private let lock = NSLock()

    /// The next picture is to be a whole one.
    func refresh() {
        lock.lock()
        whole = true
        lock.unlock()
    }

    private func make(_ wide: Int, _ high: Int) {
        if let session {
            VTCompressionSessionInvalidate(session)
        }
        session = nil
        var made: VTCompressionSession?
        let status = VTCompressionSessionCreate(
            allocator: nil, width: Int32(wide), height: Int32(high), codecType: kCMVideoCodecType_H264,
            encoderSpecification: nil, imageBufferAttributes: nil, compressedDataAllocator: nil,
            outputCallback: nil, refcon: nil, compressionSessionOut: &made)
        guard status == noErr, let made else {
            if !failed {
                failed = true
                notice(4)
            }
            return
        }
        VTSessionSetProperty(made, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(
            made, key: kVTCompressionPropertyKey_ProfileLevel, value: kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel)
        VTSessionSetProperty(made, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(made, key: kVTCompressionPropertyKey_AverageBitRate, value: 1_000_000 as CFNumber)
        VTSessionSetProperty(made, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: 30 as CFNumber)
        VTSessionSetProperty(made, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: 90 as CFNumber)
        VTSessionSetProperty(
            made, key: kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, value: 3 as CFNumber)
        VTCompressionSessionPrepareToEncodeFrames(made)
        session = made
        size = (wide, high)
        whole = true
    }

    /// `at` is when the picture was taken: the other side shows it by that clock.
    func encode(_ image: CVPixelBuffer, at: CMTime) {
        let (wide, high) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image))
        lock.lock()
        if session == nil || size != (wide, high) {
            make(wide, high)
        }
        let key = whole
        whole = false
        let session = self.session
        lock.unlock()
        guard let session else {
            return
        }
        let options: CFDictionary? =
            key ? [kVTEncodeFrameOptionKey_ForceKeyFrame: kCFBooleanTrue] as CFDictionary : nil
        VTCompressionSessionEncodeFrame(
            session, imageBuffer: image, presentationTimeStamp: at,
            duration: .invalid, frameProperties: options, infoFlagsOut: nil
        ) { status, _, sample in
            guard status == noErr, let sample else {
                return
            }
            Encoder.emit(sample)
        }
    }

    /// Writes an encoded picture out the way the call wants it: every part after a start
    /// code, and the parameter sets before a whole picture.
    private static func emit(_ sample: CMSampleBuffer) {
        guard let block = CMSampleBufferGetDataBuffer(sample),
            let format = CMSampleBufferGetFormatDescription(sample)
        else {
            return
        }
        var key = true
        if let all = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
            as? [[CFString: Any]], let first = all.first,
            let notSync = first[kCMSampleAttachmentKey_NotSync] as? Bool
        {
            key = !notSync
        }
        let start: [UInt8] = [0, 0, 0, 1]
        var unit = [UInt8]()
        if key {
            var sets = 0
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format, parameterSetIndex: 0, parameterSetPointerOut: nil, parameterSetSizeOut: nil,
                parameterSetCountOut: &sets, nalUnitHeaderLengthOut: nil)
            for index in 0..<sets {
                var pointer: UnsafePointer<UInt8>?
                var length = 0
                let status = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format, parameterSetIndex: index, parameterSetPointerOut: &pointer,
                    parameterSetSizeOut: &length, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil)
                if status == noErr, let pointer {
                    unit.append(contentsOf: start)
                    unit.append(contentsOf: UnsafeBufferPointer(start: pointer, count: length))
                }
            }
        }
        let total = CMBlockBufferGetDataLength(block)
        var bytes = [UInt8](repeating: 0, count: total)
        guard CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: total, destination: &bytes) == noErr
        else {
            return
        }
        var at = 0
        while at + 4 <= total {
            let length =
                Int(bytes[at]) << 24 | Int(bytes[at + 1]) << 16 | Int(bytes[at + 2]) << 8 | Int(bytes[at + 3])
            at += 4
            guard length > 0, at + length <= total else {
                break
            }
            unit.append(contentsOf: start)
            unit.append(contentsOf: bytes[at..<at + length])
            at += length
        }
        guard !unit.isEmpty else {
            return
        }
        // When it was taken, on the 90 kHz clock a call counts pictures by.
        let taken = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample))
        let stamp = taken.isFinite ? UInt32(truncatingIfNeeded: Int64(taken * 90_000)) : 0
        unit.withUnsafeBytes { send(1, UInt32(unit.count), key ? 1 : 0, stamp, $0) }
    }
}

let encoder = Encoder()

/// The camera's pictures in VP8, for the calls whose other side has no H.264.
final class Vp8Encoder {
    private var coder: OpaquePointer?
    private var size = (0, 0)
    private var whole = true
    private var failed = false
    private var i420 = [UInt8]()
    private var out = [UInt8](repeating: 0, count: 4 << 20)
    private let started = Date()
    private let lock = NSLock()

    func refresh() {
        lock.lock()
        whole = true
        lock.unlock()
    }

    func encode(_ image: CVPixelBuffer, at: CMTime) {
        guard CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_32BGRA else {
            return
        }
        let wide = CVPixelBufferGetWidth(image) & ~1
        let high = CVPixelBufferGetHeight(image) & ~1
        guard wide >= 16, high >= 16 else {
            return
        }
        lock.lock()
        defer { lock.unlock() }
        if coder == nil || size != (wide, high) {
            if let coder {
                zs_vp8_encoder_free(coder)
            }
            // More bits for more pixels: about 1 Mbit/s for the camera's VGA, 1.5 from 720p up.
            let kbps: Int32 = wide * high >= 1280 * 720 ? 1500 : 1000
            coder = zs_vp8_encoder_new(Int32(wide), Int32(high), kbps, 30)
            size = (wide, high)
            whole = true
            i420 = [UInt8](repeating: 0, count: wide * high * 3 / 2)
        }
        guard let coder else {
            if !failed {
                failed = true
                notice(4)
            }
            return
        }
        toI420(image, wide, high)
        let key = whole
        whole = false
        var isKey: Int32 = 0
        let ms = Int64(Date().timeIntervalSince(started) * 1000)
        let length = i420.withUnsafeBufferPointer { from in
            out.withUnsafeMutableBufferPointer { to in
                zs_vp8_encode(coder, from.baseAddress, ms, key ? 1 : 0, to.baseAddress, Int32(to.count), &isKey)
            }
        }
        guard length > 0 else {
            if length < 0 {
                whole = true
            }
            return
        }
        let taken = CMTimeGetSeconds(at)
        let stamp = taken.isFinite ? UInt32(truncatingIfNeeded: Int64(taken * 90_000)) : 0
        out.withUnsafeBytes {
            send(6, UInt32(length), isKey != 0 ? 1 : 0, stamp, UnsafeRawBufferPointer(rebasing: $0[0..<Int(length)]))
        }
    }

    /// BGRA to I420 (BT.601, studio range), as WebRTC expects it.
    private func toI420(_ image: CVPixelBuffer, _ wide: Int, _ high: Int) {
        CVPixelBufferLockBaseAddress(image, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(image, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddress(image) else {
            return
        }
        let stride = CVPixelBufferGetBytesPerRow(image)
        let source = base.assumingMemoryBound(to: UInt8.self)
        i420.withUnsafeMutableBufferPointer { target in
            let luma = target.baseAddress!
            let blue = luma + wide * high
            let red = blue + (wide / 2) * (high / 2)
            for y in 0..<high {
                let row = source + y * stride
                let line = luma + y * wide
                for x in 0..<wide {
                    let pixel = row + x * 4
                    let (b, g, r) = (Int(pixel[0]), Int(pixel[1]), Int(pixel[2]))
                    line[x] = UInt8(clamping: ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16)
                }
            }
            for y in 0..<(high / 2) {
                let top = source + (2 * y) * stride
                let bottom = top + stride
                for x in 0..<(wide / 2) {
                    let a = top + 8 * x
                    let c = bottom + 8 * x
                    let b = (Int(a[0]) + Int(a[4]) + Int(c[0]) + Int(c[4])) >> 2
                    let g = (Int(a[1]) + Int(a[5]) + Int(c[1]) + Int(c[5])) >> 2
                    let r = (Int(a[2]) + Int(a[6]) + Int(c[2]) + Int(c[6])) >> 2
                    let at = y * (wide / 2) + x
                    blue[at] = UInt8(clamping: ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128)
                    red[at] = UInt8(clamping: ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128)
                }
            }
        }
    }
}

let vp8Encoder = Vp8Encoder()
/// The camera's pictures go out in VP8 (F 1) instead of H.264.
var vp8Out = false

/// A picture of the camera: the user sees it, the other side gets it encoded.
var taken = 0
/// Whole pictures are written out too (R 1).
var wholeOut = false

func take(_ image: CVPixelBuffer, at: CMTime) {
    // The user's own small picture needs only half of them.
    taken += 1
    if taken % 2 == 1 {
        show(image, kind: 3, turns: 0, most: 240, mirrored: true)
    }
    if wholeOut {
        show(image, kind: 5, turns: 0, most: 1920, mirrored: false)
    }
    if vp8Out {
        vp8Encoder.encode(image, at: at)
    } else {
        encoder.encode(image, at: at)
    }
}

final class Camera: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    private let session = AVCaptureSession()
    private let queue = DispatchQueue(label: "zapspace.camera")
    private var ready = false
    private var last = 0.0

    private func prepare() -> Bool {
        guard let device = AVCaptureDevice.default(for: .video),
            let input = try? AVCaptureDeviceInput(device: device), session.canAddInput(input)
        else {
            return false
        }
        session.beginConfiguration()
        if session.canSetSessionPreset(.vga640x480) {
            session.sessionPreset = .vga640x480
        }
        session.addInput(input)
        let output = AVCaptureVideoDataOutput()
        output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
        output.alwaysDiscardsLateVideoFrames = true
        output.setSampleBufferDelegate(self, queue: queue)
        guard session.canAddOutput(output) else {
            session.commitConfiguration()
            return false
        }
        session.addOutput(output)
        session.commitConfiguration()
        return true
    }

    func open() {
        queue.async {
            if !self.ready {
                guard self.prepare() else {
                    notice(2)
                    return
                }
                self.ready = true
            }
            if !self.session.isRunning {
                encoder.refresh()
                self.session.startRunning()
            }
        }
    }

    func close() {
        queue.async {
            if self.session.isRunning {
                self.session.stopRunning()
            }
        }
    }

    func captureOutput(
        _ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer, from connection: AVCaptureConnection
    ) {
        guard let image = CMSampleBufferGetImageBuffer(sampleBuffer) else {
            return
        }
        // Thirty pictures a second at most, whatever the camera gives.
        let at = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let now = CMTimeGetSeconds(at)
        if now - last < 1.0 / 30.0 - 0.006 {
            return
        }
        last = now
        take(image, at: at)
    }
}

/// Pictures made up, for when the camera is not to be touched: a sky that moves.
final class Pretender {
    private let queue = DispatchQueue(label: "zapspace.pretend")
    private var timer: DispatchSourceTimer?
    private var index = 0

    func open() {
        queue.async {
            guard self.timer == nil else {
                return
            }
            encoder.refresh()
            let timer = DispatchSource.makeTimerSource(queue: self.queue)
            timer.schedule(deadline: .now(), repeating: 1.0 / 30.0)
            timer.setEventHandler { self.make() }
            timer.resume()
            self.timer = timer
        }
    }

    func close() {
        queue.async {
            self.timer?.cancel()
            self.timer = nil
        }
    }

    private func make() {
        let (wide, high) = (640, 480)
        var made: CVPixelBuffer?
        let attributes = [kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary] as CFDictionary
        guard
            CVPixelBufferCreate(nil, wide, high, kCVPixelFormatType_32BGRA, attributes, &made)
                == kCVReturnSuccess, let image = made
        else {
            return
        }
        CVPixelBufferLockBaseAddress(image, [])
        if let base = CVPixelBufferGetBaseAddress(image) {
            let stride = CVPixelBufferGetBytesPerRow(image)
            let pixels = base.assumingMemoryBound(to: UInt8.self)
            let sun = (index * 3) % (wide + 160) - 80
            for y in 0..<high {
                let row = pixels + y * stride
                let depth = Double(y) / Double(high)
                for x in 0..<wide {
                    let pixel = row + x * 4
                    let near = (x - sun) * (x - sun) + (y - 150) * (y - 150) < 46 * 46
                    if y > 330 {
                        (pixel[0], pixel[1], pixel[2]) = (70, UInt8(110 + 40 * depth), 80)
                    } else if near {
                        (pixel[0], pixel[1], pixel[2]) = (170, 230, 250)
                    } else {
                        (pixel[0], pixel[1], pixel[2]) = (UInt8(230 - 90 * depth), UInt8(160 + 40 * depth), 110)
                    }
                    pixel[3] = 255
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(image, [])
        index += 1
        take(image, at: CMClockGetTime(CMClockGetHostTimeClock()))
    }
}

// ---------------------------------------------------------------------------
// The other side's pictures, decoded
// ---------------------------------------------------------------------------

final class Decoder {
    /// Which place of a group call it decodes for; 0 when there is only one other side.
    private let place: UInt32
    private var session: VTDecompressionSession?
    private var format: CMVideoFormatDescription?
    private var sets: ([UInt8], [UInt8]) = ([], [])
    private var asked = Date.distantPast

    init(place: UInt32) {
        self.place = place
    }

    deinit {
        if let session {
            VTDecompressionSessionInvalidate(session)
        }
    }

    /// Asks for a whole picture, and not again for a while.
    private func wantWhole() {
        if Date().timeIntervalSince(asked) > 1 {
            asked = Date()
            notice(3)
        }
    }

    /// The parts of an access unit: what is between its start codes.
    private func parts(_ unit: ArraySlice<UInt8>) -> [ArraySlice<UInt8>] {
        var found = [ArraySlice<UInt8>]()
        var begin: Int? = nil
        var at = unit.startIndex
        let end = unit.endIndex
        while at + 3 <= end {
            if unit[at] == 0 && unit[at + 1] == 0 && unit[at + 2] == 1 {
                if let begin {
                    var stop = at
                    // A start code of four bytes: its first zero is not of the part before.
                    if stop > begin && unit[stop - 1] == 0 {
                        stop -= 1
                    }
                    if stop > begin {
                        found.append(unit[begin..<stop])
                    }
                }
                begin = at + 3
                at += 3
            } else {
                at += 1
            }
        }
        if let begin, begin < end {
            found.append(unit[begin..<end])
        }
        return found
    }

    private func rebuild() {
        if let session {
            VTDecompressionSessionInvalidate(session)
        }
        (session, format) = (nil, nil)
        var made: CMVideoFormatDescription?
        let (sps, pps) = sets
        let status = sps.withUnsafeBufferPointer { sps in
            pps.withUnsafeBufferPointer { pps in
                CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    allocator: kCFAllocatorDefault, parameterSetCount: 2,
                    parameterSetPointers: [sps.baseAddress!, pps.baseAddress!],
                    parameterSetSizes: [sps.count, pps.count], nalUnitHeaderLength: 4,
                    formatDescriptionOut: &made)
            }
        }
        guard status == noErr, let made else {
            return
        }
        let wanted = [kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_32BGRA] as CFDictionary
        var decoder: VTDecompressionSession?
        guard
            VTDecompressionSessionCreate(
                allocator: kCFAllocatorDefault, formatDescription: made, decoderSpecification: nil,
                imageBufferAttributes: wanted, outputCallback: nil, decompressionSessionOut: &decoder)
                == noErr
        else {
            return
        }
        (session, format) = (decoder, made)
    }

    func feed(_ unit: ArraySlice<UInt8>, turns: UInt32) {
        var slices = [ArraySlice<UInt8>]()
        var (sps, pps): ([UInt8]?, [UInt8]?) = (nil, nil)
        for part in parts(unit) {
            guard let first = part.first else {
                continue
            }
            switch first & 0x1F {
            case 7: sps = Array(part)
            case 8: pps = Array(part)
            case 1, 5: slices.append(part)
            default: break
            }
        }
        if let sps, let pps, !sps.isEmpty, !pps.isEmpty, session == nil || sets != (sps, pps) {
            sets = (sps, pps)
            rebuild()
        }
        guard let session, let format else {
            wantWhole()
            return
        }
        guard !slices.isEmpty else {
            return
        }
        var packed = [UInt8]()
        for slice in slices {
            let length = UInt32(slice.count)
            packed.append(contentsOf: [
                UInt8(length >> 24), UInt8((length >> 16) & 255), UInt8((length >> 8) & 255), UInt8(length & 255),
            ])
            packed.append(contentsOf: slice)
        }
        var block: CMBlockBuffer?
        guard
            CMBlockBufferCreateWithMemoryBlock(
                allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: packed.count,
                blockAllocator: kCFAllocatorDefault, customBlockSource: nil, offsetToData: 0,
                dataLength: packed.count, flags: 0, blockBufferOut: &block) == kCMBlockBufferNoErr,
            let block,
            CMBlockBufferReplaceDataBytes(
                with: packed, blockBuffer: block, offsetIntoDestination: 0, dataLength: packed.count)
                == kCMBlockBufferNoErr
        else {
            return
        }
        var sample: CMSampleBuffer?
        var length = packed.count
        guard
            CMSampleBufferCreateReady(
                allocator: kCFAllocatorDefault, dataBuffer: block, formatDescription: format, sampleCount: 1,
                sampleTimingEntryCount: 0, sampleTimingArray: nil, sampleSizeEntryCount: 1,
                sampleSizeArray: &length, sampleBufferOut: &sample) == noErr, let sample
        else {
            return
        }
        var broken = false
        let place = self.place
        let status = VTDecompressionSessionDecodeFrame(session, sampleBuffer: sample, flags: [], infoFlagsOut: nil)
        { status, _, image, _, _ in
            guard status == noErr, let image else {
                broken = true
                return
            }
            // The pictures of a group are drawn small, side by side.
            show(image, kind: 2, turns: turns | place << 8, most: place == 0 ? 960 : 480, mirrored: false)
        }
        if status != noErr || broken {
            wantWhole()
        }
    }
}

/// The other side's VP8 frames, decoded.
final class Vp8Decoder {
    private let place: UInt32
    private let coder: OpaquePointer?
    private var picture = [UInt8](repeating: 0, count: 3840 * 2160 * 3 / 2)
    private var asked = Date.distantPast

    init(place: UInt32) {
        self.place = place
        coder = zs_vp8_decoder_new()
    }

    deinit {
        if let coder {
            zs_vp8_decoder_free(coder)
        }
    }

    func feed(_ frame: ArraySlice<UInt8>, turns: UInt32) {
        guard let coder else {
            return
        }
        var (wide, high): (Int32, Int32) = (0, 0)
        let result = frame.withUnsafeBufferPointer { from in
            picture.withUnsafeMutableBufferPointer { to in
                zs_vp8_decode(
                    coder, from.baseAddress, Int32(from.count), to.baseAddress, Int32(to.count), &wide, &high)
            }
        }
        if result < 0 {
            if Date().timeIntervalSince(asked) > 1 {
                asked = Date()
                notice(3)
            }
            return
        }
        guard result == 1, wide > 0, high > 0 else {
            return
        }
        showI420(Int(wide), Int(high), turns: turns | place << 8, most: place == 0 ? 960 : 480)
    }

    /// Writes the decoded picture out as BGRA, no wider than `most`.
    private func showI420(_ wide: Int, _ high: Int, turns: UInt32, most: Int) {
        let step = max(1, (wide + most - 1) / most)
        let (outWide, outHigh) = (wide / step, high / step)
        guard outWide > 0, outHigh > 0 else {
            return
        }
        var pixels = [UInt8](repeating: 255, count: outWide * outHigh * 4)
        picture.withUnsafeBufferPointer { planes in
            let luma = planes.baseAddress!
            let blue = luma + wide * high
            let red = blue + (wide / 2) * (high / 2)
            pixels.withUnsafeMutableBufferPointer { target in
                for y in 0..<outHigh {
                    let (sy, line) = (y * step, target.baseAddress! + y * outWide * 4)
                    for x in 0..<outWide {
                        let sx = x * step
                        let c = Int(luma[sy * wide + sx]) - 16
                        let d = Int(blue[(sy / 2) * (wide / 2) + sx / 2]) - 128
                        let e = Int(red[(sy / 2) * (wide / 2) + sx / 2]) - 128
                        let to = line + x * 4
                        to[0] = UInt8(clamping: (298 * c + 516 * d + 128) >> 8)
                        to[1] = UInt8(clamping: (298 * c - 100 * d - 208 * e + 128) >> 8)
                        to[2] = UInt8(clamping: (298 * c + 409 * e + 128) >> 8)
                    }
                }
            }
        }
        pixels.withUnsafeBytes { send(2, UInt32(outWide), UInt32(outHigh), turns, $0) }
    }
}

// ---------------------------------------------------------------------------
// The orders
// ---------------------------------------------------------------------------

let camera = Camera()
let pretender = Pretender()
var allowed = pretend

func openCamera() {
    if pretend {
        pretender.open()
    } else if allowed {
        camera.open()
    }
}

func closeCamera() {
    if pretend {
        pretender.close()
    } else {
        camera.close()
    }
}

if pretend {
    openCamera()
} else {
    switch AVCaptureDevice.authorizationStatus(for: .video) {
    case .authorized:
        allowed = true
        openCamera()
    case .notDetermined:
        AVCaptureDevice.requestAccess(for: .video) { granted in
            if granted {
                allowed = true
                openCamera()
            } else {
                notice(1)
            }
        }
    default:
        notice(1)
    }
}

func readExactly(_ count: Int) -> [UInt8]? {
    var bytes = [UInt8](repeating: 0, count: count)
    var done = 0
    while done < count {
        let got = bytes.withUnsafeMutableBytes { read(0, $0.baseAddress! + done, count - done) }
        if got < 0 && errno == EINTR {
            continue
        }
        if got <= 0 {
            return nil
        }
        done += got
    }
    return bytes
}

/// The most places of a group call that are decoded at once.
let places = 8
var decoders = [UInt32: Decoder]()
var vp8Decoders = [UInt32: Vp8Decoder]()
while let header = readExactly(5) {
    let length = Int(header[1]) | Int(header[2]) << 8 | Int(header[3]) << 16 | Int(header[4]) << 24
    guard length <= 8 << 20, let payload = readExactly(length) else {
        break
    }
    switch header[0] {
    case UInt8(ascii: "D"):
        if payload.count > 1 {
            let place = UInt32(payload[0] >> 2)
            if place <= UInt32(places) {
                if decoders[place] == nil {
                    decoders[place] = Decoder(place: place)
                }
                decoders[place]?.feed(payload[1...], turns: UInt32(payload[0] & 3))
            }
        }
    case UInt8(ascii: "E"):
        if payload.count > 1 {
            let place = UInt32(payload[0] >> 2)
            if place <= UInt32(places) {
                if vp8Decoders[place] == nil {
                    vp8Decoders[place] = Vp8Decoder(place: place)
                }
                vp8Decoders[place]?.feed(payload[1...], turns: UInt32(payload[0] & 3))
            }
        }
    case UInt8(ascii: "X"):
        if let place = payload.first {
            decoders[UInt32(place)] = nil
            vp8Decoders[UInt32(place)] = nil
        }
    case UInt8(ascii: "F"):
        vp8Out = payload.first == 1 && zs_vp8_available() == 1
        vp8Encoder.refresh()
        encoder.refresh()
    case UInt8(ascii: "K"):
        encoder.refresh()
        vp8Encoder.refresh()
    case UInt8(ascii: "C"):
        if payload.first == 1 {
            openCamera()
        } else {
            closeCamera()
        }
    case UInt8(ascii: "R"):
        wholeOut = payload.first == 1
    case UInt8(ascii: "Q"):
        exit(0)
    default:
        break
    }
}
exit(0)
