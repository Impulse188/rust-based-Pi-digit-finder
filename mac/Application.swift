import AppKit
import SwiftUI

@main
@MainActor
final class Application: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private var window: NSWindow!
    private let model = Engine()
    private let testing = CommandLine.arguments.contains("--self-test")

    static func main() {
        let app = NSApplication.shared
        let delegate = Application()
        app.delegate = delegate
        app.setActivationPolicy(.regular)
        withExtendedLifetime(delegate) { app.run() }
    }

    func applicationDidFinishLaunching(_ note: Notification) {
        let menu = NSMenu()
        let application = NSMenu(title: "PiForge")
        application.addItem(withTitle: "About PiForge", action: #selector(NSApplication.orderFrontStandardAboutPanel(_:)), keyEquivalent: "")
        application.addItem(.separator())
        application.addItem(withTitle: "Hide PiForge", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        application.addItem(withTitle: "Quit PiForge", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let appItem = NSMenuItem(); menu.addItem(appItem); appItem.submenu = application
        let edit = NSMenu(title: "Edit")
        for (name, key, action) in [("Undo","z","undo:"), ("Cut","x","cut:"), ("Copy","c","copy:"),
                                    ("Paste","v","paste:"), ("Select All","a","selectAll:")] {
            edit.addItem(withTitle: name, action: NSSelectorFromString(action), keyEquivalent: key)
        }
        let editItem = NSMenuItem(); menu.addItem(editItem); editItem.submenu = edit
        NSApp.mainMenu = menu
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 990, height: 722),
            styleMask: [.titled, .closable, .resizable, .miniaturizable], backing: .buffered, defer: false)
        window.title = "PiForge"
        window.appearance = NSAppearance(named: .darkAqua)
        window.isReleasedWhenClosed = false
        window.delegate = self
        window.contentView = NSHostingView(rootView: Dashboard(model: model))
        window.contentMinSize = NSSize(width: 892, height: 686)
        window.setContentSize(NSSize(width: 990, height: 722))
        if !testing { window.setFrameAutosaveName("PiForgeWindow") }
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        if testing {
            Task { @MainActor in
                do {
                    try await checks()
                    print("PASS  Apple Silicon desktop integration")
                    exit(0)
                } catch {
                    print("Desktop check failed. " + error.localizedDescription)
                    exit(1)
                }
            }
        }
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool { confirmQuit() }
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        confirmQuit() ? .terminateNow : .terminateCancel
    }
    private func confirmQuit() -> Bool {
        if !model.running || model.cancelling { return true }
        let alert = NSAlert()
        alert.messageText = "Stop this calculation and quit?"
        alert.informativeText = "Previously saved digits will stay in your output folder."
        alert.addButton(withTitle: "Keep calculating")
        alert.addButton(withTitle: "Stop and quit")
        if alert.runModal() != .alertSecondButtonReturn { return false }
        model.stop()
        return true
    }

    private func waitForRun() async throws {
        for _ in 0..<600 {
            if !model.running { return }
            try await Task.sleep(nanoseconds: 100_000_000)
        }
        model.stop()
        throw Problem("Timed out waiting for the engine.")
    }
    private func snapshot(_ name: String) throws {
        guard let folder = ProcessInfo.processInfo.environment["PIFORGE_PREVIEWS"],
              let view = window.contentView else { return }
        view.layoutSubtreeIfNeeded()
        guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else {
            throw Problem("No render surface.")
        }
        view.cacheDisplay(in: view.bounds, to: bitmap)
        guard let png = bitmap.representation(using: .png, properties: [:]) else {
            throw Problem("Unable to render the dashboard.")
        }
        try png.write(to: URL(fileURLWithPath: folder).appendingPathComponent(name + ".png"), options: .withoutOverwriting)
    }

    private func checks() async throws {
        let fm = FileManager.default
        let folder = fm.temporaryDirectory.appendingPathComponent("PiForge test π " + UUID().uuidString)
        defer { try? fm.removeItem(at: folder) }
        try await Task.sleep(nanoseconds: 300_000_000)
        try snapshot("ready")
        guard try digitCount("3.14T") == 3_140_000_000_000, try digitCount("10_000") == 10000,
              (try? digitCount("0.0001K")) == nil else { throw Problem("Precision parsing.") }
        model.folder = folder
        model.amount = "50"; model.verify = true
        model.start()
        try await waitForRun()
        guard model.succeeded, let first = model.saved, model.batches == 1, model.offset == "50",
              try String(contentsOf: first, encoding: .utf8) == "3.14159265358979323846264338327950288419716939937510\n"
        else { throw Problem(model.error ?? "Verified prefix mismatch.") }
        model.verify = false
        model.prefix = first
        model.amount = "10"; model.start()
        try await waitForRun()
        guard model.succeeded, model.batches == 2, model.offset == "60",
              model.preview == "5820974944", model.savedDigits == 60, model.totalSeconds > 0
        else { throw Problem(model.error ?? "Continuation failed.") }
        guard model.prefix == nil, try String(contentsOf: first, encoding: .utf8).count == 53 else {
            throw Problem("Prefix validation changed the input.")
        }
        model.reset()
        model.checkpoint = true
        model.amount = "20"; model.start()
        try await waitForRun()
        guard model.succeeded && model.offset == "20" else { throw Problem(model.error ?? "Checkpoint save failed.") }
        model.amount = "30"; model.start()
        try await waitForRun()
        guard model.succeeded && model.preview == "264338327950288419716939937510" else {
            throw Problem(model.error ?? "Checkpoint extension mismatch.")
        }
        model.reset()
        model.amount = "100K"; model.start(speedTest: true)
        try await waitForRun()
        guard model.succeeded, model.engineSeconds > 0, model.saved == nil, model.offset == "0",
              model.arithmetic == "GMP arm64", model.workers > 0
        else { throw Problem(model.error ?? "Speed test failed.") }
        model.amount = "1M"; model.start()
        try await waitForRun()
        guard model.succeeded, model.fraction == 1, model.converted == 1000000,
              model.preview.hasPrefix("3.1415926535897932384626433832795028841971")
        else { throw Problem(model.error ?? "The million-place test failed.") }
        try await Task.sleep(nanoseconds: 300_000_000)
        try snapshot("complete")
        model.reset()
        model.amount = "100M"; model.start(); model.stop()
        try await waitForRun()
        guard !model.succeeded, model.batches == 0, model.saved == nil else { throw Problem("Cancellation failed.") }
    }
}
