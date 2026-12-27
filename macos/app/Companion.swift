import SwiftUI
import ApplicationServices

private let sidebarFill = Color(white: 0.055)
private let mainFill = Color(white: 0.08)
private let raised = Color(white: 0.13)
private let edge = Color(white: 0.17)

struct CompanionView: View {
    @ObservedObject var model: Model

    var body: some View {
        HStack(spacing: 0) {
            sidebar.frame(width: 220).background(sidebarFill)
            Rectangle().fill(edge).frame(width: 1)
            VStack(spacing: 0) {
                Group {
                    if model.tab == "Settings" { settings } else { timeline }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                if model.tab == "Timeline" { composer }
            }
            .background(mainFill)
        }
        .foregroundColor(Color(white: 0.93))
        .environment(\.colorScheme, .dark)
        .ignoresSafeArea()
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 8) {
                Logo(size: 20)
                Text("BUA Dive").font(.system(size: 14, weight: .semibold))
            }
            .padding(.horizontal, 16).padding(.top, 40).padding(.bottom, 14)
            nav("Timeline", "list.bullet")
            nav("Settings", "slider.horizontal.3")
            Rectangle().fill(edge).frame(height: 1).padding(.vertical, 12)
            HStack {
                Text("RECENT").font(.system(size: 10, weight: .semibold)).foregroundColor(.gray)
                Spacer()
                Button("+ New") { model.selected = nil; model.tab = "Timeline" }
                    .buttonStyle(.plain).font(.system(size: 10, weight: .medium)).foregroundColor(.gray)
            }
            .padding(.horizontal, 16)
            ScrollView {
                VStack(alignment: .leading, spacing: 4) {
                    if model.runs.isEmpty {
                        Text("No recent runs").font(.system(size: 11.5)).foregroundColor(.gray).padding(8)
                    }
                    ForEach(model.runs.reversed()) { run in
                        Button { model.selected = run.id; model.tab = "Timeline" } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(run.task).font(.system(size: 12)).lineLimit(1)
                                Text("\(status(run))  ·  \(String(format: "%.1f s", run.seconds))")
                                    .font(.system(size: 10)).foregroundColor(.gray)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(8)
                            .background(RoundedRectangle(cornerRadius: 7).fill(model.selected == run.id ? raised : .clear))
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 8)
            }
        }
    }

    private func nav(_ name: String, _ symbol: String) -> some View {
        Button { model.tab = name } label: {
            Label(name, systemImage: symbol)
                .font(.system(size: 13, weight: model.tab == name ? .semibold : .regular))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 9).padding(.vertical, 7)
                .background(RoundedRectangle(cornerRadius: 7).fill(model.tab == name ? raised : .clear))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain).padding(.horizontal, 10)
    }

    private func status(_ run: Run) -> String {
        switch run.success { case true?: return "Completed"; case false?: return "Stopped"; default: return "Running" }
    }

    private var timeline: some View {
        Group {
            if let run = model.runs.first(where: { $0.id == model.selected }) {
                ScrollViewReader { proxy in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 14) {
                            HStack(alignment: .top) {
                                row("You", run.task)
                                Button("Copy") {
                                    NSPasteboard.general.clearContents()
                                    NSPasteboard.general.setString(
                                        (["You: \(run.task)"] + run.steps.map { "\($0.kind): \($0.text)" }).joined(separator: "\n"),
                                        forType: .string)
                                }
                                .buttonStyle(.plain).font(.system(size: 11)).foregroundColor(.gray)
                            }
                            ForEach(run.steps) { step in row(step.kind, step.text).id(step.id) }
                        }
                        .padding(24).padding(.top, 20)
                    }
                    .onChange(of: run.steps.count) { _, _ in
                        if let last = run.steps.last { proxy.scrollTo(last.id, anchor: .bottom) }
                    }
                }
            } else {
                VStack(spacing: 10) {
                    Logo(size: 56)
                    Text("BUA Dive").font(.system(size: 34, weight: .semibold))
                    Text("Tell your Mac what to do. ⌥⇧Space opens the notch, Esc stops.")
                        .font(.system(size: 13)).foregroundColor(.gray)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    private func row(_ kind: String, _ text: String) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Text(kind).font(.system(size: 11, weight: .semibold)).foregroundColor(.gray).frame(width: 60, alignment: .leading)
            Text(text).font(.system(size: 13)).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var composer: some View {
        VStack(alignment: .leading, spacing: 8) {
            if model.running { Text("\(model.phase): \(model.line)").font(.system(size: 11)).foregroundColor(.gray).lineLimit(1) }
            HStack(spacing: 8) {
                TextField(model.running ? "Change the task..." : "What would you like to do?", text: $model.draft)
                    .textFieldStyle(.plain).font(.system(size: 13))
                    .padding(.horizontal, 12).frame(height: 36)
                    .background(RoundedRectangle(cornerRadius: 9).fill(raised))
                    .overlay(RoundedRectangle(cornerRadius: 9).stroke(edge))
                    .onSubmit { model.start(model.draft) }
                Button(action: model.voice.toggle) {
                    Label(model.listening ? "Listening" : "Voice", systemImage: "mic")
                        .padding(.horizontal, 14).frame(height: 36)
                        .background(RoundedRectangle(cornerRadius: 9).fill(model.listening ? Color(white: 0.28) : raised))
                }
                .buttonStyle(.plain)
                pill(model.running ? "Send" : "Run") { model.start(model.draft) }
                if model.running { pill("Stop", model.stop) }
            }
        }
        .padding(.horizontal, 24).padding(.bottom, 22).padding(.top, 10)
    }

    private func pill(_ name: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(name).font(.system(size: 13, weight: .semibold)).foregroundColor(.black)
                .padding(.horizontal, 18).frame(height: 36)
                .background(RoundedRectangle(cornerRadius: 9).fill(Color(white: 0.93)))
        }
        .buttonStyle(.plain)
    }

    private var settings: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text("Settings").font(.system(size: 22, weight: .semibold))
            VStack(alignment: .leading, spacing: 8) {
                Text("PROVIDER").font(.system(size: 10, weight: .semibold)).foregroundColor(.gray)
                Picker("Provider", selection: $model.provider) {
                    Text("Claude Code").tag("claude")
                    Text("OpenCode").tag("opencode")
                }
                .frame(width: 280)
                if model.provider == "claude" {
                    Picker("Model", selection: $model.modelName) {
                        Text("Haiku (fastest)").tag("haiku")
                        Text("Sonnet").tag("sonnet")
                        Text("Opus").tag("opus")
                    }
                    .frame(width: 280)
                    TextField("Path to claude (blank: find it)", text: $model.claudePath).frame(width: 380)
                } else {
                    TextField("Model as provider/model (blank: OpenCode's default)", text: $model.openCodeModel).frame(width: 380)
                    TextField("Path to opencode (blank: find it)", text: $model.openCodePath).frame(width: 380)
                }
                Text("Voice: press Voice or ⌥⇧V. Speech is recognised on this Mac.")
                    .font(.system(size: 11)).foregroundColor(.gray)
            }
            VStack(alignment: .leading, spacing: 8) {
                Text("PERMISSIONS").font(.system(size: 10, weight: .semibold)).foregroundColor(.gray)
                permission("Accessibility (required)", AXIsProcessTrusted(), "Privacy_Accessibility")
                permission("Screen Recording (window titles)", CGPreflightScreenCaptureAccess(), "Privacy_ScreenCapture")
                Button("Check again") { model.permissionTick += 1 }
            }
            .id(model.permissionTick)
        }
        .padding(24).padding(.top, 20)
    }

    private func permission(_ name: String, _ on: Bool, _ pane: String) -> some View {
        HStack {
            Image(systemName: on ? "checkmark.circle.fill" : "exclamationmark.circle")
            Text(name).font(.system(size: 13))
            if !on {
                Button("Open System Settings") {
                    NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)")!)
                }
            }
        }
    }
}
