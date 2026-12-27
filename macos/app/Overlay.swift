import SwiftUI

/// One shape to draw, in screen points measured from the top left of the main display.
struct Mark: Decodable {
    let type: String
    var x, y, width, height, cx, cy, rx, ry, from_x, from_y, to_x, to_y: Double?
    var points: [[Double]]?
    var text, label, color: String?
}

struct Marks: Decodable { let seconds: Double; let items: [Mark] }

struct MarksView: View {
    let items: [Mark]

    var body: some View {
        Canvas { context, size in
            for mark in items { draw(mark, in: context, size: size) }
        }
        .ignoresSafeArea()
    }

    private func color(_ name: String?) -> Color {
        switch name?.lowercased() {
        case "yellow": return .yellow
        case "green": return .green
        case "blue": return .blue
        case "white": return .white
        default: return Color(red: 0.96, green: 0.26, blue: 0.26)
        }
    }

    private func draw(_ m: Mark, in context: GraphicsContext, size: CGSize) {
        let tint = color(m.color)
        let pen = StrokeStyle(lineWidth: 3.5, lineCap: .round, lineJoin: .round)
        var anchor: CGPoint?
        switch m.type {
        case "box":
            let rect = CGRect(x: m.x ?? 0, y: m.y ?? 0, width: m.width ?? 0, height: m.height ?? 0)
            let path = Path(roundedRect: rect, cornerRadius: 7)
            context.fill(path, with: .color(tint.opacity(0.12)))
            context.stroke(path, with: .color(tint), style: pen)
            // A big box keeps its label inside, clear of whatever sits above it.
            anchor = CGPoint(x: rect.minX + (rect.height > 80 ? 10 : 0), y: rect.height > 80 ? rect.maxY - 20 : rect.minY - 14)
        case "circle":
            let rx = m.rx ?? 0, ry = m.ry ?? rx
            let rect = CGRect(x: (m.cx ?? 0) - rx, y: (m.cy ?? 0) - ry, width: rx * 2, height: ry * 2)
            context.stroke(Path(ellipseIn: rect), with: .color(tint), style: pen)
            anchor = CGPoint(x: rect.minX, y: rect.minY - 14)
        case "arrow":
            let from = CGPoint(x: m.from_x ?? 0, y: m.from_y ?? 0), to = CGPoint(x: m.to_x ?? 0, y: m.to_y ?? 0)
            let angle = atan2(to.y - from.y, to.x - from.x)
            var path = Path()
            path.move(to: from)
            path.addLine(to: to)
            for side in [-0.5, 0.5] {
                path.move(to: to)
                path.addLine(to: CGPoint(x: to.x - 16 * cos(angle + side), y: to.y - 16 * sin(angle + side)))
            }
            context.stroke(path, with: .color(tint), style: pen)
            anchor = CGPoint(x: from.x, y: from.y - 14)
        case "line":
            var path = Path()
            path.addLines((m.points ?? []).filter { $0.count == 2 }.map { CGPoint(x: $0[0], y: $0[1]) })
            context.stroke(path, with: .color(tint), style: pen)
        case "label":
            anchor = CGPoint(x: m.x ?? 0, y: (m.y ?? 0) + 11)
        default:
            break
        }
        guard let words = m.type == "label" ? m.text : m.label, !words.isEmpty, let at = anchor else { return }
        let text = context.resolve(Text(String(words.prefix(80))).font(.system(size: 13, weight: .semibold)).foregroundColor(.white))
        let measured = text.measure(in: CGSize(width: 320, height: 200))
        let box = CGRect(x: min(max(at.x, 4), size.width - measured.width - 20),
                         y: min(max(at.y - measured.height / 2 - 4, 4), size.height - measured.height - 12),
                         width: measured.width + 16, height: measured.height + 8)
        context.fill(Path(roundedRect: box, cornerRadius: 7), with: .color(.black.opacity(0.88)))
        context.stroke(Path(roundedRect: box, cornerRadius: 7), with: .color(tint), lineWidth: 1.5)
        context.draw(text, in: box.insetBy(dx: 8, dy: 4))
    }
}

/// A transparent, click-through window over the main display.
final class Overlay {
    private var window: NSPanel?
    private var timer: Timer?

    /// `nil` or unreadable input clears the marks.
    func show(_ json: String?) {
        timer?.invalidate()
        window?.orderOut(nil)
        window = nil
        guard let data = json?.data(using: .utf8), let marks = try? JSONDecoder().decode(Marks.self, from: data),
              let screen = NSScreen.screens.first else { return }
        let panel = NSPanel(contentRect: screen.frame, styleMask: [.borderless, .nonactivatingPanel],
                            backing: .buffered, defer: false)
        panel.level = .statusBar
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.ignoresMouseEvents = true
        panel.canHide = false
        panel.hidesOnDeactivate = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        let view = NSHostingView(rootView: MarksView(items: marks.items))
        view.safeAreaRegions = []
        panel.contentView = view
        panel.setFrame(screen.frame, display: true)
        panel.orderFrontRegardless()
        window = panel
        timer = Timer.scheduledTimer(withTimeInterval: marks.seconds, repeats: false) { [weak self] _ in self?.show(nil) }
    }
}
