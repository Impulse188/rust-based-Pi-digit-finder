// Isolated native benchmark. The engine owns all arithmetic and checks.
// Neither the process nor this dialog opens or updates a batch session.
using System;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Threading;

namespace PiForge
{
    internal sealed class SpeedTest
    {
        static readonly CultureInfo En = CultureInfo.InvariantCulture;
        internal readonly Window Dialog;
        readonly ContentControl view;
        readonly long digits;
        readonly string folder;
        readonly DeviceChoice device;
        CancellationTokenSource stop;
        bool closeAfter;
        internal string Summary { get; private set; }
        internal CheckBox Pair { get { return Part<CheckBox>("Pair"); } }
        internal Result Last { get; private set; }

        internal static bool Supports(long count)
        {
            return count >= 100000 && count <= Session.HybridLimit;
        }

        internal static ProcessStartInfo Launch(long count, string path, DeviceChoice choice)
        {
            if (!Supports(count)) throw new ArgumentOutOfRangeException("count");
            string args = count.ToString(En) + " --speed-test";
            if (count > Session.RamLimit) args += " --work-dir .";
            var info = new ProcessStartInfo(Session.Engine, args) {
                UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = path,
                RedirectStandardOutput = true, StandardOutputEncoding = Encoding.UTF8,
                RedirectStandardError = true, StandardErrorEncoding = Encoding.UTF8
            };
            info.EnvironmentVariables["PIFORGE_DESKTOP"] = "1";
            choice.Configure(info);
            return info;
        }

        internal sealed class Result
        {
            internal string Line;
            internal double Seconds;
            internal long Rate, Products;

            internal static Result Parse(string text, long count, DeviceChoice choice)
            {
                string line = text.Trim();
                var match = Regex.Match(line, @"\APASS +Native π +\| +([0-9]+) places +\| +([0-9]+\.[0-9]{6}) s +\| +([0-9]+) digits/s +\| +([0-9]+) GPU products\z");
                long rate, products;
                double seconds;
                if (!match.Success || match.Groups[1].Value != count.ToString(En)
                    || !Double.TryParse(match.Groups[2].Value, NumberStyles.AllowDecimalPoint, En, out seconds)
                    || seconds <= 0 || Double.IsInfinity(seconds)
                    || !Int64.TryParse(match.Groups[3].Value, NumberStyles.None, En, out rate) || rate <= 0
                    || !Int64.TryParse(match.Groups[4].Value, NumberStyles.None, En, out products)
                    || (choice == DeviceChoice.Cpu && products != 0)
                    || (choice.Record != null && products == 0))
                    throw new InvalidDataException("Could not confirm the checked result for this size and device. Use both programs from the same ZIP.");
                return new Result { Line = line, Seconds = seconds, Rate = rate, Products = products };
            }
        }

        internal static Result Execute(long count, string path, DeviceChoice choice, Action<string> report, CancellationToken token)
        {
            token.ThrowIfCancellationRequested();
            var info = Launch(count, path, choice);
            Directory.CreateDirectory(path);
            token.ThrowIfCancellationRequested();
            using (var child = Process.Start(info)) {
                using (token.Register(() => {
                    try { if (!child.HasExited) child.Kill(); }
                    catch (InvalidOperationException) {}
                    catch (System.ComponentModel.Win32Exception) {}
                })) {
                    var output = child.StandardOutput.ReadToEndAsync();
                    string last = "", line;
                    while ((line = child.StandardError.ReadLine()) != null) {
                        if (!line.StartsWith("@PF1\t", StringComparison.Ordinal) && line.Length > 0) last = line;
                        report(line);
                    }
                    child.WaitForExit();
                    string result = output.GetAwaiter().GetResult();
                    token.ThrowIfCancellationRequested();
                    if (child.ExitCode != 0)
                        throw new IOException(last.Length > 0 ? last : "PiForge exited without a checked result.");
                    return Result.Parse(result, count, choice);
                }
            }
        }

        internal T Part<T>(string name) where T : FrameworkElement
        {
            return (T)view.Template.FindName(name, view);
        }
        TextBlock Label(string name) { return Part<TextBlock>(name); }
        Button ActionButton(string name) { return Part<Button>(name); }

        internal SpeedTest(Window owner, long count, string path, DeviceChoice choice)
        {
            if (!Supports(count)) throw new ArgumentOutOfRangeException("count");
            digits = count;
            folder = path;
            device = choice;
            bool hybrid = count > Session.RamLimit;
            bool compare = count == Session.HybridLimit;
            Dialog = new Window {
                Owner = owner, Title = "PiForge  ·  Native π speed test",
                ShowInTaskbar = false, WindowStartupLocation = WindowStartupLocation.CenterOwner,
                Width = Math.Min(595, SystemParameters.WorkArea.Width - 10),
                MaxHeight = SystemParameters.WorkArea.Height - 10, SizeToContent = SizeToContent.Height,
                ResizeMode = ResizeMode.CanMinimize, Background = owner.Background,
                Foreground = owner.Foreground, FontFamily = owner.FontFamily, FontSize = owner.FontSize,
                UseLayoutRounding = true
            };
            Dialog.Resources.MergedDictionaries.Add(owner.Resources);
            view = new ContentControl { Template = (ControlTemplate)owner.Resources["SpeedView"], Foreground = owner.Foreground };
            Dialog.Content = view;
            view.ApplyTemplate();
            Label("Target").Text = count.ToString("N0", En) + " decimal places of π";
            Label("Device").Text = choice.Label;
            Label("Storage").Text = hybrid
                ? Desktop.Bytes(BatchSizing.Workspace(count, false, true)) + " estimated SSD scratch  ·  " + path
                : "RAM only  ·  " + Desktop.Bytes(BatchSizing.Workspace(count, false)) + " estimated workspace";
            Label("Storage").ToolTip = Label("Storage").Text;
            if (hybrid && Regex.IsMatch(path, @"(?:^|[\\/])OneDrive(?: - [^\\/]+)?(?:[\\/]|$)",
                    RegexOptions.IgnoreCase | RegexOptions.CultureInvariant))
                Label("ScratchTip").Visibility = Visibility.Visible;
            Pair.Visibility = !hybrid && choice.Record != null ? Visibility.Visible : Visibility.Collapsed;
            Part<System.Windows.Controls.Primitives.UniformGrid>("Details").Visibility =
                hybrid || choice != DeviceChoice.Cpu ? Visibility.Visible : Visibility.Collapsed;
            Part<StackPanel>("Compare").Visibility = compare ? Visibility.Visible : Visibility.Collapsed;
            Part<TextBox>("Baseline").TextChanged += delegate { Compare(); };
            Compare();
            ActionButton("Start").Click += async delegate { await RunAsync(); };
            ActionButton("Dismiss").Click += delegate {
                if (stop == null) Dialog.Close();
                else Cancel();
            };
            ActionButton("Copy").Click += delegate {
                if (String.IsNullOrEmpty(Summary)) return;
                try {
                    Clipboard.SetText(Summary);
                    ActionButton("Copy").Content = "Copied";
                } catch (System.Runtime.InteropServices.ExternalException) {
                    ActionButton("Copy").Content = "Retry copy";
                }
            };
            Dialog.Closing += (s, e) => {
                if (stop == null) return;
                e.Cancel = true;
                closeAfter = true;
                Cancel();
            };
        }

        void Compare()
        {
            string value = Part<TextBox>("Baseline").Text.Trim().Replace(',', '.');
            double seconds;
            string comparison;
            if (value.Length == 0) comparison = "Use Total Computation Time from a run without a digit file.";
            else if (!Double.TryParse(value, NumberStyles.AllowDecimalPoint, En, out seconds)
                || seconds <= 0 || Double.IsInfinity(seconds)) comparison = "Enter a positive number of seconds.";
            else if (Last == null) comparison = "The time difference will appear after a successful test.";
            else {
                double difference = Last.Seconds - seconds;
                comparison = difference == 0 ? "Both times are equal." :
                    "PiForge took " + Math.Abs(difference).ToString("0.######", En) + " s " +
                    (difference > 0 ? "more" : "less") + " than y-cruncher.";
            }
            Label("Difference").Text = comparison;
        }

        void Cancel()
        {
            Label("Status").Text = "Stopping…";
            ActionButton("Dismiss").IsEnabled = false;
            stop.Cancel();
        }

        static string Seconds(double value)
        {
            return value.ToString(value < .001 ? "0.000000" : "0.000", En) + " s";
        }

        internal static string Comparison(Result cpu, Result gpu)
        {
            double delta = 100 * (gpu.Seconds - cpu.Seconds) / cpu.Seconds;
            string difference = Math.Abs(delta) < .05 ? "within 0.05%" :
                Math.Abs(delta).ToString("0.0", En) + (delta < 0 ? "% less time with GPU" : "% more time with GPU");
            return "CPU " + Seconds(cpu.Seconds) + "   ·   CPU + GPU " + Seconds(gpu.Seconds) + "   ·   " + difference;
        }

        // The engine reports two different clocks. Device service already
        // includes the CUDA stream time. Never add either to wall time.
        internal void UpdateView(Meter m, DeviceChoice choice, string prefix)
        {
            Label("Device").Text = choice == DeviceChoice.Auto ? "Auto  ·  " + m.Backend : choice.Label;
            Label("Time").Text = Desktop.Clock(m.Elapsed);
            Label("Time").ToolTip = Seconds(m.Elapsed);
            Label("Rate").Text = m.Fraction > .022 && m.Rate >= 0 ? "≈ " + Desktop.RateText(m.Rate) : "—";
            Label("Products").Text = m.Products.ToString("N0", En);
            Label("Status").Text = prefix + m.SeriesProgress;
            Label("Progress").Text = "≈ " + Math.Floor(m.Fraction * 100).ToString(En) + "% overall";
            Part<Border>("Bar").Width = Part<Border>("Track").ActualWidth * m.Fraction;
            Label("CudaTime").Text = m.Milliseconds > 0 ? Seconds(m.Milliseconds / 1000) : "—";
            Label("DeviceTime").Text = m.DeviceNs > 0 ? Seconds(m.DeviceNs / 1e9) : "—";
            Label("Peak").Text = m.Workers == 0 ? "—" : Desktop.Bytes(m.PeakScratch);
            Label("Workers").Visibility = m.Workers == 0 ? Visibility.Collapsed : Visibility.Visible;
            Label("Workers").Text = m.Workers.ToString(En) + " CPU workers  ·  " + m.Cpu;
        }

        internal void Report(Meter m, bool complete)
        {
            // Copy only structured fields, never command lines, user paths
            // or raw exception messages. A partial run is never a PASS.
            var log = new StringBuilder();
            log.AppendLine(complete ? Last.Line : "INCOMPLETE  |  " + digits.ToString(En) + " places requested");
            log.AppendLine(Label("Device").Text);
            if (m.Workers > 0) log.AppendLine(Label("Workers").Text);
            if (!complete) log.AppendLine(m.SeriesProgress + "  ·  " + Label("Progress").Text);
            log.AppendLine("Elapsed " + Seconds(m.Elapsed) + "  ·  GPU products " + m.Products.ToString(En));
            log.AppendLine("CUDA transforms " + Label("CudaTime").Text + "  ·  GPU with transfers " + Label("DeviceTime").Text);
            log.AppendLine("Peak SSD mapped " + Label("Peak").Text);
            if (Label("PairResult").Visibility == Visibility.Visible) log.AppendLine(Label("PairResult").Text);
            foreach (string stage in m.StageTimes) log.AppendLine(stage);
            Summary = log.ToString().TrimEnd();
            ActionButton("Copy").Content = complete ? "Copy result" : "Copy details";
            ActionButton("Copy").Visibility = Visibility.Visible;
        }

        internal async Task RunAsync()
        {
            if (stop != null) return;
            stop = new CancellationTokenSource();
            var token = stop.Token;
            var timer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(125) };
            var watch = new Stopwatch();
            var meter = new Meter(digits, 0, false, 0, 0, true);
            bool paired = Pair.Visibility == Visibility.Visible && Pair.IsChecked == true;
            var active = paired ? DeviceChoice.Cpu : device;
            string prefix = paired ? "1/2  ·  " : "";
            Result baseline = null;
            Last = null;
            Summary = null;
            Compare();
            Pair.IsEnabled = false;
            Label("PairResult").Visibility = Visibility.Collapsed;
            ActionButton("Start").IsEnabled = false;
            ActionButton("Dismiss").Content = "Cancel";
            ActionButton("Copy").Visibility = Visibility.Collapsed;
            Label("TimeLabel").Text = "Elapsed";
            Label("RateLabel").Text = "Est. digits per second";
            UpdateView(meter, active, prefix);
            Label("Status").Text = "Preparing test…";
            try {
                if (digits > Session.RamLimit) {
                    long need = BatchSizing.Workspace(digits, false, true);
                    long free = await Task.Run(() => {
                        Directory.CreateDirectory(folder);
                        return Desktop.AvailableSpace(folder);
                    });
                    token.ThrowIfCancellationRequested();
                    if (free < need && MessageBox.Show(Dialog, "Estimated SSD scratch is " + Desktop.Bytes(need)
                        + ". Only " + Desktop.Bytes(free) + " is free. The calculation may fail. Continue?",
                        "PiForge speed test", MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No)
                        != MessageBoxResult.Yes) throw new OperationCanceledException();
                }
                timer.Tick += delegate {
                    if (token.IsCancellationRequested) return;
                    lock (meter) {
                        meter.Tick(watch.Elapsed.TotalSeconds);
                        UpdateView(meter, active, prefix);
                    }
                };
                timer.Start();
                // Each process exits and its stderr reader completes before
                // the next pass gets a fresh meter and timer.
                Result result;
                while (true) {
                    token.ThrowIfCancellationRequested();
                    watch.Restart();
                    result = await Task.Run(() => Execute(digits, folder, active, line => {
                        lock (meter) meter.Feed(line, watch.Elapsed.TotalSeconds);
                    }, token));
                    watch.Stop();
                    token.ThrowIfCancellationRequested();
                    if (!paired || baseline != null) break;
                    baseline = result;
                    Label("PairResult").Text = "CPU only  ·  " + Seconds(baseline.Seconds) + "  ·  Checked";
                    Label("PairResult").Visibility = Visibility.Visible;
                    active = device;
                    prefix = "2/2  ·  ";
                    meter = new Meter(digits, 0, false, 0, 0, true);
                    UpdateView(meter, active, prefix);
                }
                meter.Tick(watch.Elapsed.TotalSeconds);
                UpdateView(meter, active, prefix);
                Last = result;
                if (baseline != null) Label("PairResult").Text = Comparison(baseline, result);
                Label("Status").Text = "Passed all native checks";
                Label("Progress").Text = "100%";
                Label("Device").Text = device == DeviceChoice.Auto
                    ? (result.Products == 0 ? "Auto  ·  CPU" : "Auto  ·  " + meter.Backend) : device.Label;
                Label("TimeLabel").Text = "Engine time";
                Label("RateLabel").Text = "Digits per second";
                Label("Time").Text = result.Seconds.ToString("0.000000", En) + " s";
                Label("Time").ToolTip = Label("Time").Text;
                Label("Rate").Text = result.Rate.ToString("N0", En);
                Label("Products").Text = result.Products.ToString("N0", En);
                Part<Border>("Bar").Width = Part<Border>("Track").ActualWidth;
                Report(meter, true);
                Compare();
            } catch (OperationCanceledException) {
                watch.Stop();
                meter.Tick(watch.Elapsed.TotalSeconds);
                UpdateView(meter, active, "Cancelled  ·  ");
                if (meter.Workers > 0) Report(meter, false);
                else Label("Status").Text = "Test cancelled";
            } catch (Exception ex) {
                watch.Stop();
                meter.Tick(watch.Elapsed.TotalSeconds);
                UpdateView(meter, active, "");
                Label("Status").Text = "Test failed. " + ex.GetBaseException().Message;
                if (meter.Workers > 0) Report(meter, false);
            } finally {
                timer.Stop();
                stop.Dispose();
                stop = null;
                Pair.IsEnabled = true;
                ActionButton("Start").Content = "Run again";
                ActionButton("Start").IsEnabled = ActionButton("Dismiss").IsEnabled = true;
                ActionButton("Dismiss").Content = "Close";
                if (closeAfter) Dialog.Close();
            }
        }
    }
}
