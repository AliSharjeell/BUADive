import SwiftUI
import Carbon.HIToolbox
import ApplicationServices

final class NotchPanel: NSPanel {
    var allowKey = false
    override var canBecomeKey: Bool { allowKey }
    // Lets the panel sit over the menu bar.
    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect { frameRect }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    let model = Model()
    var window: NSWindow!
    var panel: NotchPanel!
    var statusItem: NSStatusItem!
    var hotKey: EventHotKeyRef?
    var voiceKey: EventHotKeyRef?
    let overlay = Overlay()

    func applicationDidFinishLaunching(_ notification: Notification) {
        signal(SIGPIPE, SIG_IGN)
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 980, height: 640),
                          styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                          backing: .buffered, defer: false)
        window.title = "BUA Dive"
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.isReleasedWhenClosed = false
        window.minSize = NSSize(width: 760, height: 480)
        window.contentView = NSHostingView(rootView: CompanionView(model: model))
        window.center()

        panel = NotchPanel(contentRect: NSRect(x: 0, y: 0, width: 166, height: 26),
                           styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.level = .statusBar
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.contentView = NSHostingView(rootView: NotchView(
            model: model, open: { [weak self] in self?.compose() },
            resized: { [weak self] size in DispatchQueue.main.async { self?.place(size) } }))
        place(NSSize(width: 166, height: 26))
        panel.orderFrontRegardless()

        model.onStart = { [weak self] in
            guard let self else { return }
            self.releaseKey()
            // Hide ourselves so the agent sees the app behind.
            NSApp.hide(nil)
            self.panel.orderFrontRegardless()
        }
        model.onPointer = { [weak self] in
            self?.panel.ignoresMouseEvents = true
            DispatchQueue.main.asyncAfter(deadline: .now() + 1) { self?.panel.ignoresMouseEvents = false }
        }
        panel.canHide = false
        model.onAnnotate = { [weak self] json in self?.overlay.show(json) }

        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        statusItem.button?.image = NSImage(systemSymbolName: "cursorarrow.rays", accessibilityDescription: "BUA Dive")
        let menu = NSMenu()
        menu.addItem(withTitle: "Open BUA Dive", action: #selector(showWindow), keyEquivalent: "")
        menu.addItem(withTitle: "New task", action: #selector(compose), keyEquivalent: "")
        menu.addItem(withTitle: "Voice (⌥⇧V)", action: #selector(talk), keyEquivalent: "")
        menu.addItem(withTitle: "Clear marks", action: #selector(clearMarks), keyEquivalent: "")
        menu.addItem(withTitle: "Stop", action: #selector(stop), keyEquivalent: "")
        menu.addItem(.separator())
        menu.addItem(withTitle: "Quit", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        statusItem.menu = menu

        installMenu()
        installHotKeys()
        NSEvent.addGlobalMonitorForEvents(matching: .keyDown) { [weak self] event in
            if event.keyCode == 53, let model = self?.model, Date() > model.ignoreEscapeUntil { model.stop() }
        }
        // Ask macOS to list this app under Accessibility.
        _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
        showWindow()
    }

    /// Without a main menu, copy and paste shortcuts do nothing.
    private func installMenu() {
        let main = NSMenu()
        let appItem = NSMenuItem(), editItem = NSMenuItem()
        main.addItem(appItem)
        main.addItem(editItem)
        appItem.submenu = NSMenu()
        appItem.submenu?.addItem(withTitle: "Quit BUA Dive", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let edit = NSMenu(title: "Edit")
        edit.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        editItem.submenu = edit
        NSApp.mainMenu = main
    }

    private func installHotKeys() {
        var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(GetApplicationEventTarget(), { _, event, data in
            let delegate = Unmanaged<AppDelegate>.fromOpaque(data!).takeUnretainedValue()
            var pressed = EventHotKeyID()
            GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
                              nil, MemoryLayout<EventHotKeyID>.size, nil, &pressed)
            let id = pressed.id
            DispatchQueue.main.async { if id == 2 { delegate.model.voice.toggle() } else { delegate.compose() } }
            return noErr
        }, 1, &spec, Unmanaged.passUnretained(self).toOpaque(), nil)
        RegisterEventHotKey(UInt32(kVK_Space), UInt32(optionKey | shiftKey),
                            EventHotKeyID(signature: OSType(0x42554144), id: 1),
                            GetApplicationEventTarget(), 0, &hotKey)
        RegisterEventHotKey(UInt32(kVK_ANSI_V), UInt32(optionKey | shiftKey),
                            EventHotKeyID(signature: OSType(0x42554144), id: 2),
                            GetApplicationEventTarget(), 0, &voiceKey)
    }

    private var compositionWatch: Any?

    @objc func compose() {
        panel.allowKey = true
        model.outcome = nil
        model.composing = true
        panel.makeKeyAndOrderFront(nil)
        compositionWatch = model.$composing.dropFirst().sink { [weak self] composing in
            if !composing { DispatchQueue.main.async { self?.releaseKey() } }
        }
    }

    /// Hands keyboard focus back to the app underneath.
    private func releaseKey() {
        compositionWatch = nil
        guard panel.allowKey else { return }
        panel.allowKey = false
        panel.orderOut(nil)
        panel.orderFrontRegardless()
    }

    private func place(_ size: NSSize) {
        guard let screen = NSScreen.screens.first else { return }
        panel.setFrame(NSRect(x: screen.frame.midX - size.width / 2, y: screen.frame.maxY - size.height,
                              width: size.width, height: size.height), display: true)
    }

    @objc func showWindow() {
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
    }
    @objc func stop() { model.stop() }
    @objc func talk() { model.voice.toggle() }
    @objc func clearMarks() { overlay.show(nil) }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        showWindow()
        return true
    }
    func applicationWillTerminate(_ notification: Notification) { model.stop() }
}

@main
enum Main {
    static func main() {
        let app = NSApplication.shared
        let delegate = AppDelegate()
        app.delegate = delegate
        app.setActivationPolicy(.regular)
        withExtendedLifetime(delegate) { app.run() }
    }
}
