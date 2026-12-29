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
            Part<StackPanel>("Compare").Visibility = compare ? Visibility.Visible : Visibility.Collapsed;
            Part<TextBox>("Baseline").TextChanged += delegate { Compare(); };
            Compare();
            ActionButton("Start").Click += async delegate { await RunAsync(); };
            ActionButton("Dismiss").Click += delegate {
                if (stop == null) Dialog.Close();
                else Cancel();
            };
            ActionButton("Copy").Click += delegate {
                if (Last == null) return;
                try {
                    Clipboard.SetText(Last.Line + Environment.NewLine + Label("Device").Text);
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

        internal async Task RunAsync()
        {
            if (stop != null) return;
            stop = new CancellationTokenSource();
            var token = stop.Token;
            var timer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(125) };
            var meter = new Meter(digits, 0, false, 0, 0, true);
            var watch = new Stopwatch();
            var track = Part<Border>("Track");
            var bar = Part<Border>("Bar");
            Last = null;
            Compare();
            ActionButton("Start").IsEnabled = false;
            ActionButton("Dismiss").Content = "Cancel";
            ActionButton("Copy").Visibility = Visibility.Collapsed;
            Label("TimeLabel").Text = "Elapsed";
            Label("Device").Text = device.Label;
            Label("Status").Text = "Preparing test…";
            Label("Progress").Text = "";
            Label("Time").Text = Label("Rate").Text = Label("Products").Text = "—";
            bar.Width = 0;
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
                        Label("Time").Text = Desktop.Clock(meter.Elapsed);
                        Label("Products").Text = meter.Products.ToString("N0", En);
                        Label("Status").Text = meter.Stage;
                        Label("Device").Text = device.Label + "  ·  " + meter.Backend;
                        Label("Progress").Text = "≈ " + Math.Floor(meter.Fraction * 100).ToString(En) + "%";
                        bar.Width = track.ActualWidth * meter.Fraction;
                    }
                };
                watch.Start();
                timer.Start();
                var result = await Task.Run(() => Execute(digits, folder, device, line => {
                    lock (meter) meter.Feed(line, watch.Elapsed.TotalSeconds);
                }, token));
                token.ThrowIfCancellationRequested();
                Last = result;
                Label("Status").Text = "Passed all native checks";
                Label("Progress").Text = "100%";
                Label("Device").Text = device == DeviceChoice.Auto
                    ? (result.Products == 0 ? "Auto  ·  CPU" : "Auto  ·  " + meter.Backend) : device.Label;
                Label("TimeLabel").Text = "Engine time";
                Label("Time").Text = result.Seconds.ToString("0.000000", En) + " s";
                Label("Time").ToolTip = Label("Time").Text;
                Label("Rate").Text = result.Rate.ToString("N0", En);
                Label("Products").Text = result.Products.ToString("N0", En);
                bar.Width = track.ActualWidth;
                ActionButton("Copy").Content = "Copy result";
                ActionButton("Copy").Visibility = Visibility.Visible;
                Compare();
            } catch (OperationCanceledException) {
                Label("Status").Text = "Test cancelled";
            } catch (Exception ex) {
                Label("Status").Text = "Test failed. " + ex.GetBaseException().Message;
            } finally {
                timer.Stop();
                stop.Dispose();
                stop = null;
                ActionButton("Start").Content = "Run again";
                ActionButton("Start").IsEnabled = ActionButton("Dismiss").IsEnabled = true;
                ActionButton("Dismiss").Content = "Close";
                if (closeAfter) Dialog.Close();
            }
        }
    }
}
