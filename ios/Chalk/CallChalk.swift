import AVFoundation
import Speech
import SwiftUI
import UIKit

// Call Chalk: talk to Chalk out loud. It is the same conversation as the chat (same memory,
// tools and thread), with the phone's own speech recognition listening and its own voice
// answering. Only the transcript ever leaves the phone, exactly like a typed message.

enum CallPhase {
    case connecting, listening, thinking, speaking, denied
}

/// The microphone callback runs on the audio thread, so the live recognition request sits
/// behind a lock.
private final class RequestBox: @unchecked Sendable {
    private let lock = NSLock()
    private var request: SFSpeechAudioBufferRecognitionRequest?
    var muted = false

    func set(_ request: SFSpeechAudioBufferRecognitionRequest?) {
        lock.lock(); self.request = request; lock.unlock()
    }

    func append(_ buffer: AVAudioPCMBuffer) {
        lock.lock(); let r = request; let m = muted; lock.unlock()
        if !m { r?.append(buffer) }
    }
}

@MainActor
final class CallController: NSObject, ObservableObject, AVSpeechSynthesizerDelegate {
    @Published var phase: CallPhase = .connecting
    /// What you are saying, as it is heard.
    @Published var caption = ""
    /// The sentence Chalk is saying.
    @Published var reply = ""
    @Published var muted = false { didSet { box.muted = muted } }
    @Published var speakerOn = true
    @Published var seconds = 0
    @Published var level: Float = 0
    @Published var notice: String?

    private weak var store: AppStore?
    private var thread = "general"
    private var active = false

    private let box = RequestBox()
    private let engine = AVAudioEngine()
    private let synth = AVSpeechSynthesizer()
    private let recognizer: SFSpeechRecognizer? = {
        SFSpeechRecognizer(locale: Locale.current) ?? SFSpeechRecognizer(locale: Locale(identifier: "en-US"))
    }()
    private var task: SFSpeechRecognitionTask?
    private var generation = 0

    private var chunker = SpeechChunker()
    private var accepting = false
    private var turnDone = false
    private var queued = 0
    private var spokeReply = false
    private var recentSpoken = ""
    private var endpoint: Task<Void, Never>?
    private var filler: Task<Void, Never>?
    private var clock: Task<Void, Never>?
    private var fillerQueued = false
    private var lastLevelPublish = Date.distantPast

    // MARK: - Lifecycle

    func start(store: AppStore) async {
        guard !active else { return }
        self.store = store
        thread = store.activeThreadID
        synth.delegate = self

        guard await permissions() else {
            phase = .denied
            return
        }
        guard let recognizer, recognizer.isAvailable else {
            notice = "Speech recognition isn't available right now."
            phase = .denied
            return
        }
        do {
            try configureSession()
            try startEngine()
        } catch {
            notice = "Chalk couldn't open the microphone: \(error.localizedDescription)"
            phase = .denied
            return
        }

        active = true
        NotificationCenter.default.addObserver(
            self, selector: #selector(audioInterrupted(_:)),
            name: AVAudioSession.interruptionNotification, object: nil
        )
        store.spokenTextHandler = { [weak self] id, text in self?.hear(text, thread: id) }
        store.turnFinishedHandler = { [weak self] id in self?.turnFinished(thread: id) }
        clock = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 1_000_000_000)
                self?.seconds += 1
            }
        }
        startRecognition()
        phase = .listening
        say("Hey. What's on your mind?", isReply: false)
    }

    func hangUp() {
        guard active || phase == .denied else {
            store?.callActive = false
            return
        }
        let store = self.store
        let thread = self.thread
        let length = seconds
        let wasBusy = store?.chat(thread).busy == true
        teardown()
        store?.callActive = false
        Task { @MainActor in
            if wasBusy { await store?.stop(thread: thread) }
            await store?.callEnded(thread: thread, seconds: length)
        }
    }

    /// Stop everything the call started. Safe to call twice.
    func teardown() {
        guard active else { return }
        active = false
        accepting = false
        endpoint?.cancel(); filler?.cancel(); clock?.cancel()
        task?.cancel(); task = nil
        box.set(nil)
        synth.stopSpeaking(at: .immediate)
        if engine.isRunning { engine.stop() }
        engine.inputNode.removeTap(onBus: 0)
        NotificationCenter.default.removeObserver(self)
        store?.spokenTextHandler = nil
        store?.turnFinishedHandler = nil
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    func toggleSpeaker() {
        speakerOn.toggle()
        try? AVAudioSession.sharedInstance().overrideOutputAudioPort(speakerOn ? .speaker : .none)
    }

    // MARK: - Audio setup

    private func permissions() async -> Bool {
        let speech = await withCheckedContinuation { (c: CheckedContinuation<Bool, Never>) in
            SFSpeechRecognizer.requestAuthorization { c.resume(returning: $0 == .authorized) }
        }
        guard speech else {
            notice = "Allow Speech Recognition for Chalk in Settings to make calls."
            return false
        }
        let mic = await AVAudioApplication.requestRecordPermission()
        if !mic { notice = "Allow the microphone for Chalk in Settings to make calls." }
        return mic
    }

    private func configureSession() throws {
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.defaultToSpeaker, .allowBluetooth])
        try session.setActive(true)
    }

    private func startEngine() throws {
        let input = engine.inputNode
        // Voice processing is the phone's own echo cancellation: it is what lets you talk over
        // Chalk without Chalk hearing itself.
        try? input.setVoiceProcessingEnabled(true)
        let format = input.outputFormat(forBus: 0)
        input.removeTap(onBus: 0)
        let box = self.box
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak self] buffer, _ in
            box.append(buffer)
            guard let data = buffer.floatChannelData?[0] else { return }
            let n = Int(buffer.frameLength)
            var sum: Float = 0
            for i in 0..<n { sum += data[i] * data[i] }
            let rms = n > 0 ? (sum / Float(n)).squareRoot() : 0
            Task { @MainActor in self?.publishLevel(rms) }
        }
        engine.prepare()
        try engine.start()
    }

    private func publishLevel(_ rms: Float) {
        let now = Date()
        guard now.timeIntervalSince(lastLevelPublish) > 0.05 else { return }
        lastLevelPublish = now
        level = muted ? 0 : min(1, rms * 9)
    }

    @objc private func audioInterrupted(_ note: Notification) {
        guard let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
              let type = AVAudioSession.InterruptionType(rawValue: raw) else { return }
        Task { @MainActor in
            if type == .began {
                self.synth.stopSpeaking(at: .immediate)
            } else if self.active {
                try? AVAudioSession.sharedInstance().setActive(true)
                if !self.engine.isRunning { try? self.engine.start() }
            }
        }
    }

    // MARK: - Listening

    private func startRecognition() {
        guard active, let recognizer, recognizer.isAvailable else { return }
        task?.cancel()
        generation += 1
        let mine = generation
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.shouldReportPartialResults = true
        request.taskHint = .dictation
        request.addsPunctuation = true
        if recognizer.supportsOnDeviceRecognition { request.requiresOnDeviceRecognition = true }
        box.set(request)
        task = recognizer.recognitionTask(with: request) { [weak self] result, error in
            let text = result?.bestTranscription.formattedString
            let final = result?.isFinal ?? false
            let failed = error != nil
            Task { @MainActor in self?.heard(text, final: final, failed: failed, generation: mine) }
        }
    }

    private func heard(_ text: String?, final: Bool, failed: Bool, generation mine: Int) {
        guard active, mine == generation else { return }
        if let text, !text.isEmpty {
            let busyTalking = phase == .speaking || phase == .thinking
            if busyTalking {
                // Chalk is talking or working. Only a real interruption counts.
                let words = text.split(separator: " ").count
                guard words >= 2, !looksLikeEcho(heard: text, spoken: recentSpoken) else { return }
                interrupt()
            }
            caption = text
            scheduleEndpoint(text)
            if final { commit(text) }
        } else if final || failed {
            // A recognition task only lives about a minute. Start a fresh one.
            Task { @MainActor in
                try? await Task.sleep(nanoseconds: 300_000_000)
                self.startRecognition()
            }
        }
    }

    /// About a second of quiet after you stop is the end of your turn.
    private func scheduleEndpoint(_ text: String) {
        endpoint?.cancel()
        endpoint = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 950_000_000)
            guard !Task.isCancelled, let self, self.active, self.caption == text else { return }
            self.commit(text)
        }
    }

    private func commit(_ text: String) {
        endpoint?.cancel()
        let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard active, !clean.isEmpty, let store else { return }
        caption = clean
        phase = .thinking
        reply = ""
        accepting = true
        turnDone = false
        queued = 0
        spokeReply = false
        fillerQueued = false
        chunker.reset()
        startRecognition()          // the last request is spent; keep listening for an interruption
        startFiller()
        let thread = self.thread
        Task { @MainActor in
            var tries = 0
            while store.chat(thread).busy && tries < 25 {
                try? await Task.sleep(nanoseconds: 160_000_000)
                tries += 1
            }
            await store.send(text: clean, images: [], thread: thread, voice: true)
            if store.chat(thread).error != nil, self.active, !self.spokeReply {
                self.say("Sorry, I couldn't get that through.", isReply: true)
                self.turnDone = true
            }
        }
    }

    /// The person talked over Chalk: stop the voice, stop the reply, and listen.
    private func interrupt() {
        accepting = false
        filler?.cancel()
        chunker.reset()
        queued = 0
        synth.stopSpeaking(at: .immediate)
        reply = ""
        phase = .listening
        let thread = self.thread
        if store?.chat(thread).busy == true {
            Task { @MainActor in await self.store?.stop(thread: thread) }
        }
        Haptics.tap()
    }

    // MARK: - Speaking

    private func hear(_ text: String, thread id: String) {
        guard active, accepting, id == thread else { return }
        for sentence in chunker.push(text) { say(sentence, isReply: true) }
    }

    private func turnFinished(thread id: String) {
        guard active, accepting, id == thread else { return }
        if let rest = chunker.flush() { say(rest, isReply: true) }
        if !spokeReply, let last = store?.chat(thread).messages.last(where: { !$0.isUser && !$0.isDivider }) {
            // The live stream dropped and the reply arrived by polling instead.
            let text = spokenText(last.content)
            if !text.isEmpty { say(String(text.prefix(400)), isReply: true) }
        }
        turnDone = true
        if queued == 0 { backToListening() }
    }

    private func say(_ text: String, isReply: Bool) {
        guard active else { return }
        if isReply {
            spokeReply = true
            filler?.cancel()
            phase = .speaking
            reply = text
        }
        recentSpoken = String((recentSpoken + " " + text).suffix(600))
        let utterance = AVSpeechUtterance(string: text)
        utterance.voice = Self.bestVoice
        utterance.rate = AVSpeechUtteranceDefaultSpeechRate
        utterance.preUtteranceDelay = 0
        queued += 1
        synth.speak(utterance)
    }

    /// A tool can take a few seconds. Say so once instead of sitting in silence.
    private func startFiller() {
        filler?.cancel()
        filler = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 3_600_000_000)
            guard !Task.isCancelled, let self, self.active, self.phase == .thinking, !self.spokeReply else { return }
            self.fillerQueued = true
            self.say("One sec.", isReply: false)
        }
    }

    private func backToListening() {
        guard active else { return }
        accepting = false
        phase = .listening
        reply = ""
        caption = ""
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        Task { @MainActor in
            guard self.active else { return }
            self.queued = max(0, self.queued - 1)
            if self.queued == 0 {
                if self.turnDone { self.backToListening() }
                else if self.fillerQueued && !self.spokeReply { self.fillerQueued = false }
            }
        }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {}

    /// The nicest voice installed for the person's language: premium, then enhanced, then default.
    private static let bestVoice: AVSpeechSynthesisVoice? = {
        let lang = Locale.current.identifier.replacingOccurrences(of: "_", with: "-")
        let prefix = String(lang.prefix(2))
        let candidates = AVSpeechSynthesisVoice.speechVoices().filter { $0.language.hasPrefix(prefix) }
        let exact = candidates.filter { $0.language == lang }
        return (exact.isEmpty ? candidates : exact).max { $0.quality.rawValue < $1.quality.rawValue }
            ?? AVSpeechSynthesisVoice(language: lang)
    }()
}

// MARK: - Call screen

struct CallView: View {
    @EnvironmentObject private var store: AppStore
    @StateObject private var call = CallController()

    var body: some View {
        ZStack {
            ChalkTheme.bg.ignoresSafeArea()
            RadialGradient(
                colors: [ChalkTheme.mint.opacity(glow), .clear],
                center: .center, startRadius: 10, endRadius: 360
            )
            .ignoresSafeArea()
            .animation(.easeInOut(duration: 0.5), value: call.phase)

            VStack(spacing: 0) {
                top
                Spacer(minLength: 12)
                orb
                Text(statusText)
                    .font(.chalkSerif(26, weight: .semibold))
                    .foregroundStyle(ChalkTheme.ink)
                    .padding(.top, 30)
                    .animation(.easeOut(duration: 0.2), value: statusText)
                transcript
                    .padding(.top, 14)
                Spacer(minLength: 12)
                controls
            }
            .padding(.horizontal, 28)
            .padding(.bottom, 26)
        }
        .preferredColorScheme(.dark)
        .task { await call.start(store: store) }
        .onDisappear { call.teardown() }
    }

    private var glow: Double {
        switch call.phase {
        case .speaking: return 0.22
        case .listening: return 0.10 + Double(call.level) * 0.14
        case .thinking: return 0.14
        default: return 0.06
        }
    }

    private var top: some View {
        VStack(spacing: 4) {
            Text(store.activeThreadTitle)
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(ChalkTheme.inkSoft)
            Text(call.phase == .connecting || call.phase == .denied ? "Connecting…" : callClock(call.seconds))
                .font(.system(size: 12, weight: .medium).monospacedDigit())
                .foregroundStyle(ChalkTheme.muted)
        }
        .padding(.top, 18)
    }

    private var orb: some View {
        TimelineView(.animation) { context in
            let t = context.date.timeIntervalSinceReferenceDate
            let breathe = 1 + 0.025 * sin(t * 1.6)
            let voice: Double = {
                switch call.phase {
                case .listening: return Double(call.level) * 0.14
                case .speaking: return 0.05 + 0.05 * abs(sin(t * 5.3)) * abs(sin(t * 2.1))
                case .thinking: return 0.03 * sin(t * 4)
                default: return 0
                }
            }()
            ZStack {
                ForEach(0..<3, id: \.self) { i in
                    let phase = (t * 0.55 + Double(i) / 3).truncatingRemainder(dividingBy: 1)
                    Circle()
                        .stroke(ChalkTheme.mint.opacity((1 - phase) * ringOpacity), lineWidth: 1.5)
                        .frame(width: 190 + 130 * phase, height: 190 + 130 * phase)
                }
                ChalkLogo(size: 190)
                    .scaleEffect(breathe + voice)
            }
            .frame(width: 330, height: 330)
        }
    }

    private var ringOpacity: Double {
        switch call.phase {
        case .speaking: return 0.5
        case .listening: return 0.22 + Double(call.level) * 0.4
        case .thinking: return 0.3
        default: return 0
        }
    }

    private var statusText: String {
        switch call.phase {
        case .connecting: return "Calling Chalk…"
        case .listening: return call.muted ? "You're muted" : (call.caption.isEmpty ? "Listening" : "Go on…")
        case .thinking: return "Thinking"
        case .speaking: return "Chalk"
        case .denied: return "Can't start the call"
        }
    }

    private var transcript: some View {
        let text: String = {
            if call.phase == .denied { return call.notice ?? "" }
            if call.phase == .speaking || (call.phase == .thinking && !call.reply.isEmpty) { return call.reply }
            return call.caption
        }()
        return Text(text)
            .font(.system(size: 17))
            .foregroundStyle(call.phase == .speaking ? ChalkTheme.ink : ChalkTheme.inkSoft)
            .multilineTextAlignment(.center)
            .lineLimit(5)
            .frame(maxWidth: .infinity, minHeight: 112, alignment: .top)
            .animation(.easeOut(duration: 0.15), value: text)
    }

    private var controls: some View {
        HStack(spacing: 30) {
            round(icon: call.muted ? "mic.slash.fill" : "mic.fill", on: call.muted, label: call.muted ? "Unmute" : "Mute") {
                call.muted.toggle()
                Haptics.tap()
            }
            Button {
                Haptics.warning()
                call.hangUp()
            } label: {
                Image(systemName: "phone.down.fill")
                    .font(.system(size: 26, weight: .semibold))
                    .foregroundStyle(.white)
                    .frame(width: 74, height: 74)
                    .background(ChalkTheme.coral, in: Circle())
                    .shadow(color: ChalkTheme.coral.opacity(0.4), radius: 16, y: 6)
            }
            .buttonStyle(ChalkPlainButtonStyle())
            .accessibilityLabel("End call")
            if call.phase == .denied {
                round(icon: "gearshape.fill", on: false, label: "Open Settings") {
                    if let url = URL(string: UIApplication.openSettingsURLString) {
                        UIApplication.shared.open(url)
                    }
                }
            } else {
                round(icon: call.speakerOn ? "speaker.wave.2.fill" : "ear.fill", on: !call.speakerOn, label: call.speakerOn ? "Speaker on" : "Earpiece") {
                    call.toggleSpeaker()
                    Haptics.tap()
                }
            }
        }
    }

    private func round(icon: String, on: Bool, label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: icon)
                .font(.system(size: 21, weight: .semibold))
                .foregroundStyle(on ? ChalkTheme.bg : ChalkTheme.ink)
                .frame(width: 60, height: 60)
                .background(on ? ChalkTheme.ink : ChalkTheme.panel3, in: Circle())
                .overlay(Circle().stroke(ChalkTheme.lineStrong, lineWidth: 1))
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .accessibilityLabel(label)
    }
}
