import AppKit
import Combine

struct Step: Codable, Identifiable { var id = UUID(); let kind: String; let text: String }

struct Run: Codable, Identifiable {
    var id = UUID()
    let task: String
    var started = Date()
    var seconds: Double = 0
    var success: Bool?
    var steps: [Step] = []
}

final class Model: ObservableObject {
    @Published var runs: [Run] = []
    @Published var selected: UUID?
    @Published var tab = "Timeline"
    @Published var draft = ""
    @Published var notchDraft = ""
    @Published var composing = false {
        // Hold the agent's hands while the notch has the keyboard.
        didSet { if running, composing != oldValue { send(composing ? "pause" : "resume") } }
    }
    @Published var listening = false
    @Published var notice: String?
    @Published var provider = UserDefaults.standard.string(forKey: "provider") ?? "claude" {
        didSet { UserDefaults.standard.set(provider, forKey: "provider") }
    }
    @Published var openCodeModel = UserDefaults.standard.string(forKey: "openCodeModel") ?? "" {
        didSet { UserDefaults.standard.set(openCodeModel, forKey: "openCodeModel") }
    }
    @Published var openCodePath = UserDefaults.standard.string(forKey: "openCodePath") ?? "" {
        didSet { UserDefaults.standard.set(openCodePath, forKey: "openCodePath") }
    }
    let voice = Voice()
    @Published var running = false
    @Published var phase = "Idle"
    @Published var line = ""
    @Published var question: String?
    @Published var outcome: String?
    @Published var modelName = UserDefaults.standard.string(forKey: "model") ?? "sonnet" {
        didSet { UserDefaults.standard.set(modelName, forKey: "model") }
    }
    @Published var claudePath = UserDefaults.standard.string(forKey: "claude") ?? "" {
        didSet { UserDefaults.standard.set(claudePath, forKey: "claude") }
    }
    @Published var permissionTick = 0

    /// Called before a run starts so the window gets out of the way.
    var onStart: () -> Void = {}
    var onPointer: () -> Void = {}
    var onAnnotate: (String?) -> Void = { _ in }
    var ignoreEscapeUntil = Date.distantPast

    private var process: Process?
    private var answers: FileHandle?
    private var buffer = Data()

    private var store: URL {
        let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("BUA Dive")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                 attributes: [.posixPermissions: 0o700])
        return dir.appendingPathComponent("runs.json")
    }

    init() {
        voice.onState = { [weak self] on, problem in
            self?.listening = on
            self?.notice = on ? "Listening..." : problem
            if problem != nil {
                DispatchQueue.main.asyncAfter(deadline: .now() + 6) {
                    if self?.notice == problem { self?.notice = nil }
                }
            }
        }
        voice.onPartial = { [weak self] text in self?.notice = text }
        voice.onSentence = { [weak self] text in
            guard let self else { return }
            let said = text.lowercased().trimmingCharacters(in: .punctuationCharacters)
            if self.running && (said == "stop" || said == "cancel") { self.stop() } else { self.start(text) }
        }
        if let data = try? Data(contentsOf: store), let saved = try? JSONDecoder().decode([Run].self, from: data) {
            runs = saved
        }
    }

    private func save() {
        if let data = try? JSONEncoder().encode(Array(runs.suffix(50))) {
            try? data.write(to: store, options: .atomic)
        }
    }

    func start(_ text: String) {
        let task = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !task.isEmpty else { return }
        if running {
            // A new instruction for the task in progress.
            send("say " + task.replacingOccurrences(of: "\n", with: " "))
            add("Update", task)
            question = nil
            phase = "Thinking"
            line = task
            composing = false
            draft = ""
            notchDraft = ""
            return
        }
        notice = nil
        composing = false
        draft = ""
        notchDraft = ""
        let run = Run(task: task)
        runs.append(run)
        selected = run.id
        running = true
        outcome = nil
        phase = "Thinking"
        line = "Starting"
        onStart()
        onAnnotate(nil)

        let child = Process()
        child.executableURL = Bundle.main.url(forResource: "buadive-mac", withExtension: nil)
        let claude = provider == "claude"
        var args = ["run", "--provider", provider, "--model", claude ? modelName : openCodeModel]
        let path = claude ? claudePath : openCodePath
        if !path.isEmpty { args += ["--cli", path] }
        // "--" keeps a task that starts with a dash from being read as an option.
        child.arguments = args + ["--", task]
        let out = Pipe(), input = Pipe(), errors = Pipe()
        child.standardOutput = out
        child.standardInput = input
        child.standardError = errors
        answers = input.fileHandleForWriting
        buffer = Data()

        out.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            guard !data.isEmpty else { return }
            DispatchQueue.main.async { if self?.process === child { self?.consume(data) } }
        }
        child.terminationHandler = { [weak self] done in
            out.fileHandleForReading.readabilityHandler = nil
            let rest = out.fileHandleForReading.readDataToEndOfFile()
            let problem = String(data: errors.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
            DispatchQueue.main.async {
                guard let self, self.process === done else { return }
                self.consume(rest)
                if self.running {
                    let why = problem.trimmingCharacters(in: .whitespacesAndNewlines)
                    self.finish(false, why.isEmpty ? "The agent stopped unexpectedly" : why)
                }
            }
        }
        process = child
        do { try child.run() } catch { finish(false, error.localizedDescription) }
    }

    private func consume(_ data: Data) {
        buffer.append(data)
        while let end = buffer.firstIndex(of: 10) {
            let raw = buffer.subdata(in: buffer.startIndex..<end)
            buffer.removeSubrange(buffer.startIndex...end)
            guard let event = try? JSONSerialization.jsonObject(with: raw) as? [String: String],
                  let kind = event["event"], let text = event["text"] else { continue }
            handle(kind, text)
        }
    }

    private func handle(_ kind: String, _ text: String) {
        switch kind {
        case "thinking": phase = "Thinking"
        case "status": line = text; add("Thinking", text)
        case "action": phase = "Acting"; line = text; add("Action", text)
        case "input":
            ignoreEscapeUntil = Date().addingTimeInterval(1)
            if text == "click" || text == "scroll" { onPointer() }
        case "annotate": add("Marked", "Drew on the screen"); onAnnotate(text)
        case "confirm": phase = "Waiting"; question = text; add("Asked", text)
        case "done": add("Done", text); finish(true, text)
        case "error": add("Error", text); finish(false, text)
        default: break
        }
    }

    private func add(_ kind: String, _ text: String) {
        guard !runs.isEmpty else { return }
        runs[runs.count - 1].steps.append(Step(kind: kind, text: text))
    }

    func answer(_ yes: Bool) {
        question = nil
        phase = "Acting"
        add("Answer", yes ? "Allowed" : "Not allowed")
        send(yes ? "yes" : "no")
    }

    private func send(_ message: String) {
        try? answers?.write(contentsOf: Data((message + "\n").utf8))
    }

    func stop() {
        onAnnotate(nil)
        guard running, let child = process else { return }
        // The model call is a child of the agent; end it too.
        let pkill = Process()
        pkill.executableURL = URL(fileURLWithPath: "/usr/bin/pkill")
        pkill.arguments = ["-P", String(child.processIdentifier)]
        try? pkill.run()
        child.terminate()
        add("Stopped", "Stopped by you")
        finish(false, "Stopped")
    }

    private func finish(_ success: Bool, _ text: String) {
        running = false
        question = nil
        phase = success ? "Done" : "Stopped"
        line = text
        outcome = text
        if !runs.isEmpty {
            runs[runs.count - 1].success = success
            runs[runs.count - 1].seconds = Date().timeIntervalSince(runs[runs.count - 1].started)
        }
        save()
        process = nil
        let shown = text
        DispatchQueue.main.asyncAfter(deadline: .now() + 14) { [weak self] in
            if self?.outcome == shown, self?.running == false { self?.outcome = nil }
        }
    }
}
