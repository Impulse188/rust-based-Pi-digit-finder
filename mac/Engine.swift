import AppKit
import Foundation
import SwiftUI

enum Value: String, CaseIterable, Identifiable {
    case pi, e, ln2, ln10
    var id: String { rawValue }
    var label: String {
        switch self {
        case .pi: return "π"
        case .e: return "e"
        case .ln2: return "ln(2)"
        case .ln10: return "ln(10)"
        }
    }
    var limit: Int { self == .pi ? 10_000_000_000_000 : 100_000_000 }
}

struct Problem: LocalizedError {
    let errorDescription: String?
    init(_ text: String) { errorDescription = text }
}

// Expand suffixes with integers so offsets can never round to another digit.
func digitCount(_ input: String) throws -> Int {
    let bad = Problem("Use a whole number of places such as 500, 1.5M or 1B.")
    var s = input.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
    let scale = ["K": 3, "M": 6, "B": 9, "T": 12][String(s.suffix(1))] ?? 0
    if scale > 0 { s.removeLast() }
    let parts = s.split(separator: ".", omittingEmptySubsequences: false)
    guard parts.count == 1 || (parts.count == 2 && scale > 0),
          parts.allSatisfy({ !$0.isEmpty && $0.first != "_" && $0.last != "_" && !$0.contains("__")
              && $0.utf8.allSatisfy({ ($0 >= 48 && $0 <= 57) || $0 == 95 }) }) else { throw bad }
    var fraction = parts.count == 2 ? parts[1].replacingOccurrences(of: "_", with: "") : ""
    guard fraction.dropFirst(scale).allSatisfy({ $0 == "0" }) else { throw bad }
    fraction = String(fraction.prefix(scale))
    let expanded = parts[0].replacingOccurrences(of: "_", with: "") + fraction
        + String(repeating: "0", count: scale - fraction.count)
    guard let n = Int(expanded), n <= Value.pi.limit else { throw Problem("The largest end position is 10T.") }
    return n
}

func number(_ n: Int) -> String {
    n.formatted(.number.locale(Locale(identifier: "en_US")))
}

func duration(_ t: Double) -> String {
    if t <= 0 { return "00:00.000" }
    if t < 0.000001 { return String(format: "%.0f ns", t * 1e9) }
    if t < 0.001 { return String(format: "%.3f µs", t * 1e6) }
    if t < 1 { return String(format: "%.3f ms", t * 1000) }
    let n = Int(t)
    if n < 60 { return String(format: "00:%02d.%03d", n, Int(t * 1000) % 1000) }
    if n < 3600 { return String(format: "%02d:%02d", n / 60, n % 60) }
    return String(format: "%d:%02d:%02d", n / 3600, n / 60 % 60, n % 60)
}

struct Request {
    let constant: Value
    let count: Int
    let start: Int
    let verify: Bool
    let speed: Bool
    let checkpoint: Bool
    let folder: URL
    let prefix: URL?
    var end: Int { start + count }
    var output: URL?
    var arguments: [String] {
        var a = [String(count), "--cpu"]
        if speed {
            a.append("--speed-test")
            if end > 1_000_000_000 { a += ["--work-dir", folder.path] }
            return a
        }
        a += ["--constant", constant.rawValue, "--start", String(start)]
        if let prefix { a += ["--prefix", prefix.path] }
        if verify { a.append("--verify") }
        if checkpoint || end > 10_000_000_000 {
            a += ["--work-dir", folder.path]
        } else if end > 1_000_000_000 {
            a += ["--hybrid", "--work-dir", folder.path]
        }
        if let output { a += ["-o", output.path] }
        return a
    }
}

@MainActor
final class Engine: ObservableObject {
    @Published var constant = Value.pi
    @Published var amount = "1M"
    @Published var offset = "0"
    @Published var folder = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("PiForge", isDirectory: true)
    @Published var prefix: URL?
    @Published var verify = false
    @Published var checkpoint = false
    @Published var repeatBatches = false
    @Published var adaptive = false
    @Published var running = false
    @Published var cancelling = false
    @Published var stage = "Ready to calculate"
    @Published var error: String?
    @Published var fraction = 0.0
    @Published var converted = 0
    @Published var requested = 0
    @Published var seconds = 0.0
    @Published var engineSeconds = 0.0
    @Published var totalSeconds = 0.0
    @Published var speed = 0.0
    @Published var workers = ProcessInfo.processInfo.activeProcessorCount
    @Published var arithmetic = "Apple Silicon"
    @Published var samples = [0.0]
    @Published var preview = ""
    @Published var saved: URL?
    @Published var savedDigits = 0
    @Published var batches = 0
    @Published var benchmark = false
    @Published var succeeded = false

    private var child: Process?
    private var request: Request?
    private var clock: Timer?
    private var began = 0.0
    private var lastSample = 0.0
    private var previousFraction = 0.0
    private var second = false
    private var published = false
    private var verified = false
    private var benchmarkTime: Double?
    private var message = ""
    private var generation = 0
    var executable: URL { Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/piforge") }
    var eta: String {
        if !running || fraction < 0.035 || seconds < 0.8 { return "—" }
        return "≈ " + duration(max(1, seconds * (1 - fraction) / fraction))
    }
    var canTest: Bool {
        guard constant == .pi, prefix == nil, (try? digitCount(offset)) == 0,
              let n = try? digitCount(amount) else { return false }
        return (100_000...10_000_000_000).contains(n)
    }

    func reset() {
        guard !running else { return }
        generation += 1
        amount = "1M"; offset = "0"; prefix = nil
        repeatBatches = false; adaptive = false; checkpoint = false; verify = false
        saved = nil; preview = ""; batches = 0; savedDigits = 0; totalSeconds = 0
        succeeded = false; benchmark = false; requested = 0; converted = 0
        seconds = 0; engineSeconds = 0; speed = 0; fraction = 0; samples = [0]
        stage = "Ready to calculate"; error = nil
    }

    func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true; panel.canChooseFiles = false; panel.canCreateDirectories = true
        panel.prompt = "Choose folder"
        if panel.runModal() == .OK, let url = panel.url { folder = url }
    }

    func choosePrefix() {
        let panel = NSOpenPanel()
        panel.prompt = "Use π prefix"
        if panel.runModal() != .OK { return }
        guard let url = panel.url else { return }
        do {
            let f = try FileHandle(forReadingFrom: url)
            defer { try? f.close() }
            let size = try f.seekToEnd()
            guard size > 0, size <= 10_000_000_000_004 else { throw Problem("Invalid prefix size.") }
            try f.seek(toOffset: size - min(size, 2))
            let tail = try f.readToEnd() ?? Data()
            let suffix = tail.suffix(2) == Data([13,10]) ? 2 : (tail.last == 10 ? 1 : 0)
            try f.seek(toOffset: 0)
            let head = try f.read(upToCount: 2) ?? Data()
            let body = Int(size) - suffix
            guard (body == 1 && head.first == 51) || (body >= 3 && head == Data([51,46]))
            else { throw Problem("Select a text file starting with 3. followed by digits of π.") }
            prefix = url; offset = String(max(body - 2, 0)); error = nil
        } catch { self.error = error.localizedDescription }
    }

    func makeRequest(speedTest: Bool) throws -> Request {
        let n = try digitCount(amount), first = try digitCount(offset)
        guard n > 0, first + n <= constant.limit else {
            throw Problem("Enter at least one digit and end within " + number(constant.limit) + " places.")
        }
        if speedTest && !canTest { throw Problem("Use π from zero with 100K to 10B digits.") }
        let pi = constant == .pi
        var r = Request(constant: constant, count: n, start: first,
            verify: !speedTest && pi && verify, speed: speedTest,
            checkpoint: !speedTest && pi && checkpoint, folder: folder, prefix: pi ? prefix : nil)
        if !speedTest {
            let stem = constant.rawValue + "-" + String(first + 1) + "-" + String(r.end)
            let file = folder.appendingPathComponent(stem + ".txt")
            r.output = FileManager.default.fileExists(atPath: file.path)
                ? folder.appendingPathComponent(stem + "-" + UUID().uuidString.prefix(8) + ".txt") : file
        }
        return r
    }

    func start(speedTest: Bool = false) {
        guard !running else { return }
        generation += 1
        do {
            let r = try makeRequest(speedTest: speedTest)
            try FileManager.default.createDirectory(at: r.folder, withIntermediateDirectories: true)
            if r.end > 1_000_000_000 || r.checkpoint {
                let scratch = r.checkpoint || r.end > 10_000_000_000 ? (r.verify ? 60 : 36) : (r.verify ? 24 : 16)
                let estimate = Int64(scratch * r.end + (r.speed ? 0 : r.count + 3))
                if let free = try? r.folder.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
                    .volumeAvailableCapacityForImportantUsage, free < estimate {
                    let alert = NSAlert()
                    alert.messageText = "The selected disk may run out of space"
                    alert.informativeText = "Estimated space is " + ByteCountFormatter.string(fromByteCount: estimate, countStyle: .file) + "."
                    alert.addButton(withTitle: "Cancel"); alert.addButton(withTitle: "Continue")
                    guard alert.runModal() == .alertSecondButtonReturn else { repeatBatches = false; return }
                }
            }
            let p = Process()
            p.executableURL = executable
            p.arguments = r.arguments
            p.currentDirectoryURL = r.folder
            var environment = ProcessInfo.processInfo.environment
            environment["PIFORGE_DESKTOP"] = "1"
            p.environment = environment
            let pipe = Pipe()
            p.standardOutput = pipe; p.standardError = pipe
            p.standardInput = FileHandle.nullDevice
            try p.run()
            child = p; request = r; benchmark = speedTest
            requested = r.count; converted = 0; speed = 0; fraction = 0
            seconds = 0; engineSeconds = 0; samples = [0]; lastSample = 0; previousFraction = 0
            stage = "Starting engine"; error = nil; running = true; cancelling = false
            succeeded = false; second = false; published = false; verified = false
            benchmarkTime = nil; message = ""
            began = ProcessInfo.processInfo.systemUptime
            clock = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in
                Task { @MainActor in self?.tick() }
            }
            let job = generation
            // Read to EOF off the UI thread. One serial producer preserves
            // event order even when a read ends in the middle of a UTF-8 line.
            DispatchQueue.global(qos: .userInitiated).async {
                var buffer = Data()
                while true {
                    let part = pipe.fileHandleForReading.availableData
                    if part.isEmpty { break }
                    buffer.append(part)
                    while let eol = buffer.firstIndex(of: 10) {
                        let line = String(decoding: buffer[..<eol], as: UTF8.self)
                        buffer.removeSubrange(...eol)
                        DispatchQueue.main.async { [weak self] in self?.feed(line, job: job) }
                    }
                }
                p.waitUntilExit()
                let code = p.terminationStatus
                DispatchQueue.main.async { [weak self] in self?.finish(code, job: job) }
            }
        } catch {
            self.error = error.localizedDescription
            stage = "Unable to start"; repeatBatches = false
        }
    }

    func stop() {
        repeatBatches = false
        guard let p = child, p.isRunning else { return }
        cancelling = true; stage = "Stopping…"; p.terminate()
    }

    private func tick() {
        guard running else { return }
        seconds = ProcessInfo.processInfo.systemUptime - began
        if seconds - lastSample >= 0.45 {
            let rate = Double(requested) * max(0, fraction - previousFraction) / (seconds - lastSample)
            speed = rate; previousFraction = fraction; lastSample = seconds
            samples.append(rate)
            if samples.count > 150 { samples.removeFirst() }
        }
    }

    private func feed(_ line: String, job: Int) {
        guard job == generation, let r = request else { return }
        if line.hasPrefix("PiForge error: ") { message = String(line.dropFirst(15)); return }
        if r.speed && line.hasPrefix("PASS  Native π") {
            let pieces = line.components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }
            if pieces.count == 5, pieces[1] == String(r.count) + " places",
               pieces[2].hasSuffix(" s"), let t = Double(pieces[2].dropLast(2)), t.isFinite, t > 0,
               pieces[4] == "0 GPU products" { benchmarkTime = t }
            return
        }
        let fields = line.split(separator: "\t", omittingEmptySubsequences: false)
        guard fields.count == 7, fields[0] == "@PF1", let done = Int(fields[3]), let total = Int(fields[4]) else { return }
        let key = String(fields[1])
        if key == "arithmetic" { workers = done; arithmetic = total == 1 ? "GMP arm64" : "Portable Rust"; return }
        if key == "timing" { engineSeconds += Double(done) / 1e9; return }
        if key == "computed" { verified = true; converted = r.count; return }
        if key == "published" { published = done == r.count && total == done; return }
        if key == "second" { second = true; return }
        if cancelling { return }
        let part = fields[2] == "end" ? 1.0 : (total > 0 ? min(1, Double(done) / Double(total)) : 0)
        let span: (String, Double, Double)
        switch key {
        case "load": span = ("Reading checkpoint", 0, 0.02)
        case "series": span = ("Computing the series", 0.02, 0.42)
        case "merge": span = ("Extending checkpoint", 0.42, 0.46)
        case "audit": span = ("Checking the series", 0.46, 0.49)
        case "checkpoint": span = ("Saving checkpoint", 0.49, 0.5)
        case "root": span = ("Computing square root", 0.5, 0.64)
        case "divide": span = ("Dividing and checking", 0.64, 0.8)
        case "decimal":
            span = ("Converting decimal places", 0.8, 1)
            if !second { converted = min(r.count, done) }
        case "write": stage = "Writing and checking the file"; fraction = 0.99; return
        default: return
        }
        let phase = span.1 + (span.2 - span.1) * part
        let weighted = r.verify ? (second ? 0.38 + 0.62 * phase : 0.38 * phase) : phase
        fraction = max(fraction, 0.985 * weighted)
        stage = (second ? "Verifying  ·  " : "") + span.0
    }

    private func finish(_ status: Int32, job: Int) {
        guard job == generation, let r = request else { return }
        clock?.invalidate(); clock = nil; tick()
        child = nil; running = false; request = nil
        defer { cancelling = false }
        guard status == 0 && verified && (r.speed ? benchmarkTime != nil : published) else {
            repeatBatches = false
            stage = cancelling ? "Stopped" : "Calculation stopped"
            if !cancelling { error = message.isEmpty ? "The engine did not return a checked result." : message }
            return
        }
        fraction = 1; converted = r.count; succeeded = true
        if let time = benchmarkTime { engineSeconds = time }
        speed = Double(r.count) / max(0.000000001, r.speed ? engineSeconds : seconds)
        samples.append(speed)
        if r.speed { stage = "Speed test passed"; return }
        guard let path = r.output else { return }
        stage = "Saved and verified"; saved = path
        totalSeconds += seconds; savedDigits += r.count; batches += 1
        if let f = try? FileHandle(forReadingFrom: path) {
            defer { try? f.close() }
            if let data = try? f.read(upToCount: 128) {
                preview = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
            }
        }
        offset = String(r.end); prefix = nil
        if adaptive && repeatBatches, let n = try? digitCount(amount), n == r.count {
            let growth = seconds < 30 ? 2.0 : (seconds < 60 ? 1.25 : 1.0)
            amount = String(min(r.constant.limit - r.end, max(n, min(100_000_000, Int(Double(n) * growth)))))
        }
        if repeatBatches && r.end < r.constant.limit {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { [weak self] in
                guard let self, self.generation == job, self.repeatBatches, !self.running else { return }
                self.start()
            }
        } else { repeatBatches = false }
    }
}
