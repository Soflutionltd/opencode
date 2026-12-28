import AVFoundation
import Speech

// Apple offers this recogniser to Swift alone. It turns sound into words and nothing else: the
// microphone, the voice and the turns of the call are in Rust. All of it runs on the Mac.
public typealias Told = @convention(c) (UInt64, Int32, UnsafePointer<CChar>) -> Void

private enum Kind: Int32 {
    case ready, fetching, partial, final, settled, failed
}

@_cdecl("arc_ears_exist")
public func exist() -> Bool {
    if #available(macOS 26.0, *) { return SpeechTranscriber.isAvailable }
    return false
}

/// `told` hears of this pair of ears by `id`, from any thread, until `arc_ears_end`.
@_cdecl("arc_ears_start")
public func start(_ id: UInt64, _ language: UnsafePointer<CChar>, _ told: Told) -> UnsafeMutableRawPointer? {
    guard #available(macOS 26.0, *) else { return nil }
    let ears = Ears(id: id, told: told)
    ears.open(String(cString: language))
    return Unmanaged.passRetained(ears).toOpaque()
}

@_cdecl("arc_ears_hear")
public func hear(_ ears: UnsafeMutableRawPointer, _ samples: UnsafePointer<Float>, _ count: Int, _ rate: Double) {
    guard #available(macOS 26.0, *) else { return }
    Unmanaged<Ears>.fromOpaque(ears).takeUnretainedValue().hear(samples, count, rate)
}

/// Makes what was heard so far final.
@_cdecl("arc_ears_settle")
public func settle(_ ears: UnsafeMutableRawPointer) {
    guard #available(macOS 26.0, *) else { return }
    Unmanaged<Ears>.fromOpaque(ears).takeUnretainedValue().settle()
}

@_cdecl("arc_ears_end")
public func end(_ ears: UnsafeMutableRawPointer) {
    guard #available(macOS 26.0, *) else { return }
    Unmanaged<Ears>.fromOpaque(ears).takeRetainedValue().end()
}

@available(macOS 26.0, *)
private final class Ears: @unchecked Sendable {
    private let id: UInt64
    private let told: Told
    private let lock = NSLock()
    private let (stream, input) = AsyncStream<AnalyzerInput>.makeStream()
    // Under the lock.
    private var analyzer: SpeechAnalyzer?
    private var format: AVAudioFormat?
    private var converter: AVAudioConverter?
    private var work: Task<Void, Never>?

    init(id: UInt64, told: Told) {
        self.id = id
        self.told = told
    }

    private func tell(_ kind: Kind, _ words: String = "") {
        words.withCString { told(id, kind.rawValue, $0) }
    }

    func open(_ language: String) {
        let task = Task {
            do {
                try await listen(language)
            } catch is CancellationError {
            } catch {
                tell(.failed, error.localizedDescription)
            }
        }
        lock.withLock { work = task }
    }

    private func listen(_ language: String) async throws {
        let wanted = Locale(identifier: language)
        guard let locale = await SpeechTranscriber.supportedLocale(equivalentTo: wanted) else {
            return tell(.failed, "language")
        }
        let words = SpeechTranscriber(locale: locale, transcriptionOptions: [],
                                      reportingOptions: [.volatileResults, .fastResults], attributeOptions: [])
        if let request = try await AssetInventory.assetInstallationRequest(supporting: [words]) {
            tell(.fetching)
            try await request.downloadAndInstall()
        }
        let analyzer = SpeechAnalyzer(modules: [words])
        let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [words])
        try await analyzer.prepareToAnalyze(in: format)
        try await analyzer.start(inputSequence: stream)
        try Task.checkCancellation()
        lock.withLock { (self.analyzer, self.format) = (analyzer, format) }
        tell(.ready)
        for try await result in words.results {
            tell(result.isFinal ? .final : .partial, String(result.text.characters))
        }
    }

    func hear(_ samples: UnsafePointer<Float>, _ count: Int, _ rate: Double) {
        lock.lock()
        defer { lock.unlock() }
        guard let format, count > 0,
              let own = AVAudioFormat(standardFormatWithSampleRate: rate, channels: 1),
              let heard = AVAudioPCMBuffer(pcmFormat: own, frameCapacity: AVAudioFrameCount(count)),
              let room = heard.floatChannelData?[0]
        else { return }
        room.update(from: samples, count: count)
        heard.frameLength = AVAudioFrameCount(count)
        if converter?.inputFormat != own { converter = AVAudioConverter(from: own, to: format) }
        let length = AVAudioFrameCount((Double(count) * format.sampleRate / rate).rounded(.up)) + 16
        guard let converter, let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: length) else { return }
        nonisolated(unsafe) var given = false
        nonisolated(unsafe) let whole = heard
        converter.convert(to: out, error: nil) { _, status in
            status.pointee = given ? .noDataNow : .haveData
            defer { given = true }
            return given ? nil : whole
        }
        if out.frameLength > 0 { input.yield(AnalyzerInput(buffer: out)) }
    }

    func settle() {
        guard let analyzer = lock.withLock({ analyzer }) else { return tell(.settled) }
        Task {
            try? await analyzer.finalize(through: nil)
            tell(.settled)
        }
    }

    func end() {
        let (analyzer, work) = lock.withLock {
            defer { (self.analyzer, self.format, self.work) = (nil, nil, nil) }
            return (self.analyzer, self.work)
        }
        input.finish()
        work?.cancel()
        if let analyzer { Task { await analyzer.cancelAndFinishNow() } }
    }
}
