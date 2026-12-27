import SwiftUI

/// Flat top, rounded bottom: hangs from the top edge of the screen.
struct NotchShape: Shape {
    var radius: CGFloat
    func path(in r: CGRect) -> Path {
        Path { p in
            p.move(to: CGPoint(x: r.minX, y: r.minY))
            p.addLine(to: CGPoint(x: r.maxX, y: r.minY))
            p.addArc(tangent1End: CGPoint(x: r.maxX, y: r.maxY), tangent2End: CGPoint(x: r.minX, y: r.maxY), radius: radius)
            p.addArc(tangent1End: CGPoint(x: r.minX, y: r.maxY), tangent2End: CGPoint(x: r.minX, y: r.minY), radius: radius)
            p.closeSubpath()
        }
    }
}

struct Wave: View {
    let active: Bool
    var body: some View {
        TimelineView(.animation(minimumInterval: 1.0 / 24, paused: !active)) { context in
            let t = context.date.timeIntervalSinceReferenceDate
            HStack(spacing: 2) {
                ForEach(0..<16, id: \.self) { i in
                    let envelope = sin(Double(i) / 15 * .pi)
                    let motion = active ? abs(sin(t * 6 + Double(i) * 0.9)) : 0.12
                    Capsule().fill(Color(white: 0.8)).frame(width: 1.5, height: 2 + 11 * envelope * motion)
                }
            }
        }
        .frame(width: 54, height: 14)
    }
}

struct Logo: View {
    let size: CGFloat
    var body: some View {
        if let url = Bundle.main.url(forResource: "logo", withExtension: "png"), let image = NSImage(contentsOf: url) {
            Image(nsImage: image).resizable().interpolation(.high).frame(width: size, height: size)
        }
    }
}

struct NotchView: View {
    @ObservedObject var model: Model
    let open: () -> Void
    let resized: (CGSize) -> Void

    private var expanded: Bool { model.running || model.composing || model.outcome != nil || model.notice != nil }

    var body: some View {
        VStack(spacing: 10) {
            header
            if model.composing {
                ComposerField(text: $model.notchDraft, submit: { model.start(model.notchDraft) },
                              cancel: { model.composing = false })
                    .frame(height: 22)
            } else if let notice = model.notice {
                Text(notice).font(.system(size: 13, weight: .medium)).foregroundColor(.white)
                    .multilineTextAlignment(.center).lineLimit(3).fixedSize(horizontal: false, vertical: true)
            } else if let question = model.question {
                Text(question).font(.system(size: 13, weight: .medium)).foregroundColor(.white)
                    .multilineTextAlignment(.center).fixedSize(horizontal: false, vertical: true)
                HStack {
                    Button("Don't allow") { model.answer(false) }
                    Button("Allow") { model.answer(true) }.buttonStyle(.borderedProminent)
                }
            } else if expanded {
                Text(model.line).font(.system(size: model.running ? 16 : 13, weight: .semibold))
                    .foregroundColor(.white).multilineTextAlignment(.center).lineLimit(5)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.horizontal, expanded ? 14 : 10)
        .padding(.vertical, expanded ? 12 : 5)
        .frame(width: expanded ? 440 : 166)
        .background(NotchShape(radius: expanded ? 20 : 13).fill(.black))
        .environment(\.colorScheme, .dark)
        .fixedSize()
        .background(GeometryReader { g in
            Color.clear
                .onAppear { resized(g.size) }
                .onChange(of: g.size) { _, size in resized(size) }
        })
    }

    private var header: some View {
        HStack(spacing: 9) {
            Logo(size: expanded ? 18 : 15)
            Wave(active: model.listening || (model.running && model.question == nil))
            if expanded {
                Text(model.runs.last.map { model.composing ? "What would you like to do?" : $0.task } ?? "What would you like to do?")
                    .font(.system(size: 13)).foregroundColor(Color(white: 0.92)).lineLimit(1)
                Spacer(minLength: 4)
                Button(action: model.voice.toggle) {
                    Image(systemName: model.listening ? "mic.fill" : "mic").font(.system(size: 11))
                        .foregroundColor(Color(white: model.listening ? 1 : 0.6))
                }
                .buttonStyle(.plain).help("Voice (⌥⇧V)")
                if model.running {
                    HStack(spacing: 5) {
                        ProgressView().controlSize(.small).scaleEffect(0.6).frame(width: 12, height: 12)
                        Text(model.phase).font(.system(size: 11, weight: .semibold))
                    }
                    .foregroundColor(.black).padding(.horizontal, 9).padding(.vertical, 4)
                    .background(RoundedRectangle(cornerRadius: 7).fill(Color(white: 0.93)))
                    .environment(\.colorScheme, .light)
                    Button(action: model.stop) {
                        RoundedRectangle(cornerRadius: 2).fill(Color(red: 0.96, green: 0.45, blue: 0.45))
                            .frame(width: 8, height: 8)
                            .frame(width: 22, height: 22)
                            .background(Circle().fill(Color(white: 0.14)))
                    }
                    .buttonStyle(.plain).help("Stop (Esc)")
                }
            }
        }
        .contentShape(Rectangle())
        .onTapGesture { open() }
    }
}

/// AppKit field so Return and Esc behave, and focus lands in the panel at once.
struct ComposerField: NSViewRepresentable {
    @Binding var text: String
    let submit: () -> Void
    let cancel: () -> Void

    func makeNSView(context: Context) -> NSTextField {
        let field = NSTextField()
        field.placeholderString = "Type a task or a change, then Return"
        field.isBordered = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.textColor = .white
        field.font = .systemFont(ofSize: 14)
        field.alignment = .center
        field.delegate = context.coordinator
        DispatchQueue.main.async { field.window?.makeFirstResponder(field) }
        return field
    }
    func updateNSView(_ view: NSTextField, context: Context) {
        context.coordinator.parent = self
        if view.stringValue != text { view.stringValue = text }
    }
    func makeCoordinator() -> Coordinator { Coordinator(parent: self) }

    final class Coordinator: NSObject, NSTextFieldDelegate {
        var parent: ComposerField
        init(parent: ComposerField) { self.parent = parent }
        func controlTextDidChange(_ note: Notification) {
            if let field = note.object as? NSTextField { parent.text = field.stringValue }
        }
        func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
            if selector == #selector(NSResponder.insertNewline(_:)) { parent.submit(); return true }
            if selector == #selector(NSResponder.cancelOperation(_:)) { parent.cancel(); return true }
            return false
        }
    }
}
