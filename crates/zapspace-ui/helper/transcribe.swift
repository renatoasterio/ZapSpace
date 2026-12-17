// zapspace-transcribe: writes down what is said in a sound.
//
//   zapspace-transcribe <file> <language> [<language>…]
//
// The recognition is the system's own (the Speech framework's `SpeechTranscriber`, macOS 26
// and later) and runs on this Mac: nothing of the sound or of the words leaves it, and the
// system asks no permission for it. The models of each language are the system's too; one
// that is not here yet is downloaded by the system the first time it is needed.
//
// A sound does not say which language it is in. It is written down in each of the languages
// given (`pt-BR`, `en-US`…). The first one is the language the sounds are expected in: it
// is kept unless another was heard clearly, and more surely than it (see `chosen`).
//
// On the standard output: the language that won on the first line, then the words. Nothing
// at all when no speech was recognized. When it does not work, one word of why on the
// standard error and a status that is not zero: 3 (`unsupported`) on a system that has no
// such recognizer, 4 (`no-model`) when no language given could be used, 1 for the rest.

import AVFoundation
import Foundation
import Speech

func fail(_ why: String, status: Int32 = 1) -> Never {
    FileHandle.standardError.write((why + "\n").data(using: .utf8)!)
    exit(status)
}

/// What one language made of the sound.
struct Reading {
    let language: String
    let text: String
    /// How sure the recognizer was, from 0 to 1, over all the words.
    let confidence: Double
}

/// The language could not be used: the system has no model for it, here or to download.
struct NoModel: Error {}

/// How sure the recognizer has to be of a language that is not the expected one for it to
/// win. The recognizer of a language makes words of that language out of any sound: a short
/// "é", or Portuguese under noise, comes out of the English one as "Yeah." or "That's
/// awesome.", and with a confidence that passes the right reading's often enough (one in
/// ten such sounds, measured on recordings of people talking). What is really spoken in the
/// other language is heard with more than this: 0.84 and up on English, against 0.78 at the
/// most on what English made of Portuguese.
let clear = 0.8

/// The reading to keep. `expected` is what the first language given made of the sound, when
/// it could be used, and `others` what the rest made of it, in the order they were given.
/// One of the others wins only when it is surer than the expected one and was heard clearly;
/// with no expected reading to weigh against, the surest of the others is all there is.
func chosen(expected: Reading?, others: [Reading]) -> Reading? {
    var best = expected
    for reading in others where reading.confidence > (best?.confidence ?? 0) {
        if expected == nil || reading.confidence >= clear {
            best = reading
        }
    }
    return best
}

@available(macOS 26.0, *)
func read(_ url: URL, in language: String) async throws -> Reading {
    guard let locale = await SpeechTranscriber.supportedLocale(equivalentTo: Locale(identifier: language)) else {
        throw NoModel()
    }
    let transcriber = SpeechTranscriber(
        locale: locale, transcriptionOptions: [], reportingOptions: [],
        attributeOptions: [.transcriptionConfidence])
    // The model of a language that is here may still be told as not installed for a moment:
    // what counts is whether the system has something to bring.
    if await AssetInventory.status(forModules: [transcriber]) != .installed,
        let request = try? await AssetInventory.assetInstallationRequest(supporting: [transcriber])
    {
        do {
            try await request.downloadAndInstall()
        } catch {
            throw NoModel()
        }
    }
    let file = try AVAudioFile(forReading: url)
    let analyzer = SpeechAnalyzer(modules: [transcriber])
    async let heard: (String, Double, Int) = {
        var (text, sum, count) = ("", 0.0, 0)
        for try await result in transcriber.results {
            text += String(result.text.characters)
            for run in result.text.runs {
                if let confidence = run.transcriptionConfidence {
                    sum += confidence
                    count += 1
                }
            }
        }
        return (text, sum, count)
    }()
    if let last = try await analyzer.analyzeSequence(from: file) {
        try await analyzer.finalizeAndFinish(through: last)
    } else {
        await analyzer.cancelAndFinishNow()
    }
    let (text, sum, count) = try await heard
    // A language the sound is not in leaves punctuation and little else.
    let words = text.split(whereSeparator: { !$0.isLetter && !$0.isNumber }).count
    return Reading(
        language: language,
        text: text.trimmingCharacters(in: .whitespacesAndNewlines),
        confidence: words > 0 && count > 0 ? sum / Double(count) : 0)
}

let arguments = Array(CommandLine.arguments.dropFirst())
guard arguments.count >= 2 else {
    fail("usage: zapspace-transcribe <file> <language> [<language>…]")
}
let source = URL(fileURLWithPath: arguments[0])
guard FileManager.default.isReadableFile(atPath: source.path) else {
    fail("unreadable")
}

if #available(macOS 26.0, *), SpeechTranscriber.isAvailable {
    var expected: Reading?
    var others: [Reading] = []
    var (heard, missing) = (0, 0)
    for (place, language) in arguments.dropFirst().enumerated() {
        do {
            let reading = try await read(source, in: language)
            heard += 1
            if place == 0 {
                expected = reading
            } else {
                others.append(reading)
            }
        } catch is NoModel {
            missing += 1
        } catch {
            // The sound could not be read in this language; another may still do.
        }
    }
    guard heard > 0 else {
        missing > 0 ? fail("no-model", status: 4) : fail("failed")
    }
    if let best = chosen(expected: expected, others: others), best.confidence > 0, !best.text.isEmpty {
        print(best.language)
        print(best.text)
    }
} else {
    fail("unsupported", status: 3)
}
