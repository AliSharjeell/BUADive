// Manual fixture for the ignored macOS occlusion regression test.
// Run with `swift scripts/macos-window-capture-fixture.swift`, then use the
// printed environment variables with `cargo test -p buadive-cursor --lib
// captures_target_window_even_when_fully_occluded -- --ignored`.
// Both synthetic windows close automatically after 90 seconds.
import AppKit
import Darwin

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let screen = NSScreen.screens.last ?? NSScreen.main!
let visible = screen.visibleFrame
let frame = NSRect(x: visible.midX - 160, y: visible.midY - 110, width: 320, height: 220)
func fixture(_ title: String, _ color: NSColor) -> NSWindow {
    let window = NSWindow(contentRect: frame, styleMask: [.titled], backing: .buffered, defer: false)
    window.title = title
    window.backgroundColor = color
    window.isOpaque = true
    window.hasShadow = false
    window.level = .floating
    window.isReleasedWhenClosed = false
    window.orderFrontRegardless()
    return window
}
let target = fixture("BUADive Capture Fixture Target", .red)
let overlay = fixture("BUADive Capture Fixture Overlay", .blue)
print("BUADIVE_FIXTURE_TARGET=\(target.windowNumber) BUADIVE_FIXTURE_OVERLAY=\(overlay.windowNumber)")
fflush(stdout)
RunLoop.current.run(until: Date(timeIntervalSinceNow: 90))
overlay.close()
target.close()
