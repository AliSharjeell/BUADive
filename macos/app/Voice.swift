import AVFoundation
import Speech

/// Listens until a short silence, then hands over the sentence.
final class Voice {
    var onPartial: (String) -> Void = { _ in }
    var onSentence: (String) -> Void = { _ in }
    var onState: (Bool, String?) -> Void = { _, _ in }

    private let engine = AVAudioEngine()
    private let recognizer = SFSpeechRecognizer()
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var task: SFSpeechRecognitionTask?
    private var silence: Timer?
    private var heard = ""
    private(set) var listening = false
    private var starting = false

    func toggle() {
        if listening { finish(send: true) } else { start() }
    }

    private func start() {
        guard !starting else { return }
        starting = true
        SFSpeechRecognizer.requestAuthorization { [weak self] status in
            AVCaptureDevice.requestAccess(for: .audio) { microphone in
                DispatchQueue.main.async {
                    self?.starting = false
                    guard status == .authorized, microphone else {
                        self?.onState(false, "Allow Microphone and Speech Recognition for BUA Dive in System Settings")
                        return
                    }
                    self?.listen()
                }
            }
        }
    }

    private func listen() {
        guard let recognizer, recognizer.isAvailable else {
            onState(false, "Speech recognition is not available right now")
            return
        }
        // Audio stays on this Mac; without on-device support we do not listen.
        guard recognizer.supportsOnDeviceRecognition else {
            onState(false, "On-device speech recognition is not installed. Turn on Dictation in Keyboard settings.")
            return
        }
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.requiresOnDeviceRecognition = true
        request.shouldReportPartialResults = true
        let input = engine.inputNode
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else {
            onState(false, "No microphone found")
            return
        }
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { buffer, _ in request.append(buffer) }
        do { try engine.start() } catch {
            input.removeTap(onBus: 0)
            onState(false, error.localizedDescription)
            return
        }
        self.request = request
        heard = ""
        listening = true
        onState(true, nil)
        task = recognizer.recognitionTask(with: request) { [weak self] result, error in
            DispatchQueue.main.async {
                guard let self, self.listening, self.request === request else { return }
                if let result {
                    self.heard = result.bestTranscription.formattedString
                    self.onPartial(self.heard)
                    self.wait(1.4)
                    if result.isFinal { self.finish(send: true) }
                } else if error != nil {
                    self.finish(send: true)
                }
            }
        }
        wait(8)
    }

    private func wait(_ seconds: TimeInterval) {
        silence?.invalidate()
        silence = Timer.scheduledTimer(withTimeInterval: seconds, repeats: false) { [weak self] _ in
            self?.finish(send: true)
        }
    }

    func finish(send: Bool) {
        guard listening else { return }
        listening = false
        silence?.invalidate()
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        request?.endAudio()
        task?.cancel()
        request = nil
        task = nil
        onState(false, nil)
        if send, !heard.isEmpty { onSentence(heard) }
    }
}
