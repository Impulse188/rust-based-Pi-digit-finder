import AppKit
import SwiftUI

private let mint = Color(red: 0.37, green: 0.89, blue: 0.77)
private let ink = Color(red: 0.045, green: 0.068, blue: 0.10)
private let panel = Color(red: 0.08, green: 0.115, blue: 0.16)
private let quiet = Color(red: 0.65, green: 0.72, blue: 0.8)

private extension View {
    func card() -> some View {
        self.padding(20).background(panel, in: RoundedRectangle(cornerRadius: 16))
            .overlay(RoundedRectangle(cornerRadius: 16).stroke(.white.opacity(0.08)))
    }
}

private struct Trace: View {
    let points: [Double]
    var body: some View {
        Canvas { context, area in
            for row in 0...3 {
                var line = Path()
                let y = area.height * Double(row) / 3
                line.move(to: CGPoint(x: 0, y: y)); line.addLine(to: CGPoint(x: area.width, y: y))
                context.stroke(line, with: .color(quiet.opacity(0.25)), style: StrokeStyle(lineWidth: 0.7, dash: [3, 5]))
            }
            let peak = max(1, points.max() ?? 0)
            guard points.count > 1 else { return }
            var trace = Path()
            for (i, value) in points.enumerated() {
                let pt = CGPoint(x: area.width * Double(i) / Double(points.count - 1),
                                 y: area.height * (1 - 0.94 * value / peak))
                if i == 0 { trace.move(to: pt) } else { trace.addLine(to: pt) }
            }
            context.stroke(trace, with: .color(mint), lineWidth: 2)
            trace.addLine(to: CGPoint(x: area.width, y: area.height))
            trace.addLine(to: CGPoint(x: 0, y: area.height))
            trace.closeSubpath()
            context.fill(trace, with: .linearGradient(Gradient(colors: [mint.opacity(0.3), mint.opacity(0.02)]),
                startPoint: .zero, endPoint: CGPoint(x: 0, y: area.height)))
        }.accessibilityLabel("Estimated processing rate during this batch")
    }
}

struct Dashboard: View {
    @ObservedObject var model: Engine
    var header: some View {
        HStack(spacing: 12) {
            Image(nsImage: NSApp.applicationIconImage).resizable().frame(width: 38, height: 38)
            Text("PiForge").font(.system(size: 23, weight: .semibold))
            Text(Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "")
                .foregroundColor(quiet)
            Spacer()
            Picker("Constant", selection: $model.constant) {
                ForEach(Value.allCases) { c in Text(c.label).tag(c) }
            }.labelsHidden().pickerStyle(.segmented).frame(width: 244).controlSize(.large)
                .disabled(model.running).onChange(of: model.constant) { _ in model.reset() }
            Spacer()
            Button { model.reset() } label: { Label("New session", systemImage: "plus") }
                .disabled(model.running).controlSize(.large)
        }
    }

    private var total: Int {
        ((try? digitCount(model.amount)) ?? 0) + ((try? digitCount(model.offset)) ?? 0)
    }

    private var storage: String {
        if model.constant == .pi && (model.checkpoint || total > 10_000_000_000) { return "Reusable checkpoints" }
        if total > 1_000_000_000 { return "RAM + SSD scratch" }
        return "RAM only"
    }

    var setup: some View {
        VStack(alignment: .leading, spacing: 13) {
            Text("Calculation").font(.system(size: 18, weight: .semibold))
            Text(model.running ? "Next batch size" : "Digits per batch").foregroundColor(quiet)
            TextField("1M", text: $model.amount).textFieldStyle(.roundedBorder).controlSize(.large)
                .disabled(model.running && model.benchmark)
            HStack {
                ForEach(model.constant == .pi ? ["1M", "10M", "100M", "1B"] : ["100K", "1M", "10M", "100M"], id: \.self) { choice in
                    Button(choice) { model.amount = choice }.controlSize(.small)
                }
            }.disabled(model.running && model.benchmark)
            HStack {
                Text("Start after").foregroundColor(quiet)
                Spacer()
                if model.constant == .pi {
                    Button(model.prefix == nil ? "Use file" : "Clear file") {
                        if model.prefix != nil { model.prefix = nil; model.offset = "0" }
                        else { model.choosePrefix() }
                    }.buttonStyle(.link).disabled(model.running)
                }
            }
            TextField("0", text: $model.offset).textFieldStyle(.roundedBorder).controlSize(.large)
                .disabled(model.running || model.prefix != nil)
            if let prefix = model.prefix {
                Text(prefix.lastPathComponent).font(.caption).foregroundColor(quiet).lineLimit(1).truncationMode(.middle)
            }
            Divider()
            if model.constant == .pi {
                Toggle("Extra verification", isOn: $model.verify)
                    .help("Recompute using the independent Ramanujan formula.").disabled(model.running)
                Toggle("Keep checkpoints", isOn: $model.checkpoint)
                    .help("Save series work for later batches. Large jobs can require substantial disk space.").disabled(model.running)
            }
            Toggle("Continue automatically", isOn: $model.repeatBatches).disabled(model.running && model.benchmark)
            Toggle("Adaptive batch size", isOn: $model.adaptive)
                .help("Grow quick batches up to 100M places. You can enter a different amount during a run.")
                .disabled(!model.repeatBatches || (model.running && model.benchmark))
            Spacer(minLength: 0)
            Text("Save location").foregroundColor(quiet)
            Button { model.chooseFolder() } label: {
                HStack {
                    Image(systemName: "folder")
                    Text(model.folder.lastPathComponent).lineLimit(1).truncationMode(.middle)
                    Spacer(); Image(systemName: "ellipsis")
                }.frame(maxWidth: .infinity)
            }.controlSize(.large).help(model.folder.path).disabled(model.running)
            Text(storage).font(.caption).foregroundColor(quiet)
            if model.running {
                Button { model.stop() } label: { Text(model.cancelling ? "Stopping…" : "Stop calculation").frame(maxWidth: .infinity) }
                    .controlSize(.large).disabled(model.cancelling)
            } else {
                HStack(spacing: 8) {
                    Button { model.start() } label: {
                        Text(model.batches == 0 ? "Calculate" : "Next batch").fontWeight(.semibold)
                            .frame(maxWidth: .infinity).foregroundColor(ink)
                    }.buttonStyle(.borderedProminent).tint(mint).controlSize(.large).keyboardShortcut(.defaultAction)
                    if model.constant == .pi {
                        Button("Speed test") { model.start(speedTest: true) }.controlSize(.large).disabled(!model.canTest)
                            .help("One checked CPU run from zero, 100K to 10B, without file output, extra verification or checkpoints.")
                    }
                }
            }
        }.toggleStyle(.switch).controlSize(.small).frame(width: 250).card()
    }

    private func metric(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).foregroundColor(quiet)
            Text(value).font(.system(size: 17, weight: .semibold)).monospacedDigit().lineLimit(1).minimumScaleFactor(0.68)
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private var results: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack {
                Text(model.stage).fontWeight(.semibold)
                Spacer()
                Text(model.benchmark ? "Speed test" : "Batch " + String(max(1, model.batches + (model.running ? 1 : 0))))
                    .foregroundColor(quiet)
            }
            HStack(alignment: .firstTextBaseline) {
                Text(number(model.converted)).font(.system(size: 34, weight: .semibold)).monospacedDigit()
                let size = model.requested > 0 ? model.requested : ((try? digitCount(model.amount)) ?? 0)
                Text("/ " + number(size) + " converted").foregroundColor(quiet)
                Spacer()
                Text((model.running ? "≈ " : "") + String(Int(model.fraction * 100)) + "%")
                    .font(.system(size: 23, weight: .medium)).foregroundColor(mint)
            }.lineLimit(1).minimumScaleFactor(0.55)
            ProgressView(value: model.fraction).tint(mint)
            HStack {
                metric("Elapsed", duration(model.seconds))
                metric(model.succeeded ? "Compute time" : "Est. time left", model.succeeded ? duration(model.engineSeconds) : model.eta)
                metric("Total saved", number(model.savedDigits))
            }
        }.card()
    }

    var body: some View {
        VStack(spacing: 18) {
            header
            HStack(alignment: .top, spacing: 16) {
                setup
                VStack(spacing: 14) {
                    results
                    VStack(alignment: .leading, spacing: 14) {
                        HStack {
                            Text(model.succeeded ? "Average speed" : "Estimated speed").fontWeight(.semibold)
                            Spacer()
                            Text((model.running ? "≈ " : "") + number(Int(min(model.speed, 1e17))) + " digits/s")
                                .monospacedDigit().foregroundColor(mint)
                        }
                        Trace(points: model.samples).frame(minHeight: 56, maxHeight: .infinity)
                        HStack {
                            Text("Saved batches  " + String(model.batches))
                            Spacer()
                            Text("Total elapsed  " + duration(model.totalSeconds + (model.running && !model.benchmark ? model.seconds : 0)))
                                .monospacedDigit()
                        }.font(.callout).foregroundColor(quiet)
                    }.card()
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text(model.error != nil ? "Details" : "Last saved digits").fontWeight(.semibold)
                            Spacer()
                            Button("Show in Finder") {
                                if let saved = model.saved { NSWorkspace.shared.activateFileViewerSelecting([saved]) }
                            }.buttonStyle(.link).disabled(model.saved == nil)
                        }
                        if let problem = model.error {
                            Text(problem).foregroundColor(.orange).textSelection(.enabled).lineLimit(3).help(problem)
                        } else {
                            Text(model.preview.isEmpty ? "Verified digits will appear here after saving." : model.preview)
                                .font(.system(size: 14, design: .monospaced)).foregroundColor(model.preview.isEmpty ? quiet : mint)
                                .textSelection(.enabled).lineLimit(3)
                        }
                    }.frame(maxWidth: .infinity, minHeight: 72, alignment: .topLeading).card()
                }.frame(maxWidth: .infinity)
            }
            HStack {
                Image(systemName: "cpu")
                Text(model.arithmetic + "   ·   " + String(model.workers) + " CPU workers")
                Spacer()
                Text("Progress estimates include arithmetic before conversion.")
            }.font(.callout).foregroundColor(quiet)
        }.padding(22).background(ink).foregroundColor(.white).tint(mint).preferredColorScheme(.dark)
            .frame(minWidth: 892, minHeight: 686)
    }
}
