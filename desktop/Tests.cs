using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;

namespace PiForge
{
    internal static class Tests
    {
        static void Check(bool ok, string label)
        {
            if (!ok) throw new Exception(label);
            Console.WriteLine("PASS  " + label);
        }
        static void Snapshot(Desktop d, string path)
        {
            SnapshotView(d.Window, path);
        }
        static void SnapshotView(FrameworkElement element, string path)
        {
            element.UpdateLayout();
            var frame = new RenderTargetBitmap((int)element.ActualWidth, (int)element.ActualHeight, 96, 96, PixelFormats.Pbgra32);
            frame.Render(element);
            var encoder = new PngBitmapEncoder();
            encoder.Frames.Add(BitmapFrame.Create(frame));
            using (var f = File.Create(path)) encoder.Save(f);
        }

        static async Task SpeedChecks(Desktop d, string root, string previews)
        {
            string path = Path.Combine(root, "speed test π");
            var card = DeviceChoice.Parse("cuda:0\t16384 MiB\tNVIDIA GeForce RTX 5080 Laptop GPU");
            var launch = SpeedTest.Launch(Session.HybridLimit, path, card);
            Check(launch.FileName == Session.Engine && launch.WorkingDirectory == path
                && launch.Arguments == "10000000000 --speed-test --work-dir . --gpu-device cuda:0"
                && launch.EnvironmentVariables["PIFORGE_GPU_SIGNATURE"] == card.Record
                && launch.EnvironmentVariables["PIFORGE_DESKTOP"] == "1"
                && !launch.UseShellExecute && launch.CreateNoWindow && launch.RedirectStandardOutput
                && launch.RedirectStandardError, "Native speed test pins GPU and selects isolated scratch");
            Check(SpeedTest.Launch(Session.RamLimit, path, DeviceChoice.Auto).Arguments == "1000000000 --speed-test"
                && SpeedTest.Launch(100000, path, DeviceChoice.Cpu).Arguments == "100000 --speed-test --cpu",
                "Auto and CPU speed tests through 1B use RAM");
            string cpu = "PASS  Native π  |  100000 places  |  0.250000 s  |  400000 digits/s  |  0 GPU products";
            string gpu = cpu.Replace(" 0 GPU", " 4 GPU");
            Check(SpeedTest.Result.Parse(cpu, 100000, DeviceChoice.Cpu).Rate == 400000
                && SpeedTest.Result.Parse(gpu, 100000, card).Products == 4
                && SpeedTest.Result.Parse(cpu, 100000, DeviceChoice.Auto).Seconds == .25, "Parse native times and products");
            var baseline = SpeedTest.Result.Parse(cpu, 100000, DeviceChoice.Cpu);
            var fast = SpeedTest.Result.Parse(gpu.Replace("0.250000", "0.200000").Replace("400000", "500000"), 100000, card);
            Check(SpeedTest.Comparison(baseline, fast).Contains("20.0% less time with GPU")
                && SpeedTest.Comparison(fast, baseline).Contains("25.0% more time with GPU")
                && SpeedTest.Comparison(fast, fast).Contains("within 0.05%"), "CPU and GPU timing differences use the CPU as denominator");
            var pair = new SpeedTest(d.Window, 100000000, path, card);
            pair.Dialog.Show();
            try {
                Check(pair.Pair.Visibility == Visibility.Visible && pair.Pair.IsChecked == false,
                    "CPU comparison is opt-in for selected GPU benchmarks in RAM");
                pair.Pair.IsChecked = true;
                SnapshotView(pair.Dialog, Path.Combine(previews, "comparison.png"));
            } finally { pair.Dialog.Close(); }
            var large = new SpeedTest(d.Window, Session.HybridLimit, Path.Combine(root, "OneDrive", "Scratch"), card);
            large.Dialog.Show();
            try {
                Check(large.Pair.Visibility == Visibility.Collapsed &&
                    large.Part<System.Windows.Controls.TextBlock>("ScratchTip").Visibility == Visibility.Visible,
                    "Large single run flags a synced scratch path without running a second 10B test");
                var partial = new Meter(Session.HybridLimit, 0, false, 0, 0, true);
                partial.Feed("@PF1\tarithmetic\tbegin\t24\t1\t0\t0", 0);
                partial.Feed("@PF1\tseries\tbegin\t0\t1000\t0\t0", .1);
                partial.Feed("@PF1\tseries\ttick\t450\t1000\t500\t600000000", 119);
                partial.Tick(119);
                partial.Feed("@PF1\tseries\ttick\t470\t1000\t600\t700000000", 120);
                partial.Feed("@PF1\tresources\ttick\t2000000000\t1040000000\t600\t700000000", 120);
                partial.Tick(120);
                large.UpdateView(partial, card, "Cancelled  ·  ");
                large.Report(partial, false);
                Check(large.Last == null && large.Summary.StartsWith("INCOMPLETE") && !large.Summary.Contains("PASS") &&
                    !large.Summary.Contains(root) && large.Summary.Contains("24 CPU workers") &&
                    large.Summary.Contains("Series work  47.0%") && large.Summary.Contains("16% overall") &&
                    large.Summary.Contains("GPU products 600") && large.Summary.Contains("CUDA transforms 0.700 s") &&
                    large.Summary.Contains("GPU with transfers 1.040 s") && large.Summary.Contains("Peak SSD mapped 2 GB") &&
                    large.Part<System.Windows.Controls.TextBlock>("Rate").Text.StartsWith("≈ "),
                    "Incomplete details report separate progress, real counters and clocks without paths or a passing result");
                SnapshotView(large.Dialog, Path.Combine(previews, "partial.png"));
            } finally { large.Dialog.Close(); }
            int rejected = 0;
            foreach (var invalid in new[] { gpu, cpu.Replace("100000", "100001"), cpu + "\n" + cpu,
                    cpu.Replace("PASS", "FAIL"), cpu.Replace("0.250000", "0.000000") }) {
                try { SpeedTest.Result.Parse(invalid, 100000, DeviceChoice.Cpu); }
                catch (InvalidDataException) { rejected++; }
            }
            try { SpeedTest.Result.Parse(cpu, 100000, card); }
            catch (InvalidDataException) { rejected++; }
            Check(rejected == 6, "Reject invalid, mismatched, duplicate and wrong-device results");
            d.Box("Amount").Text = "99999";
            Check(!d.B("SpeedTest").IsEnabled, "Speed test excludes tiny counts");
            d.Box("Amount").Text = "100K";
            d.Box("Offset").Text = "1";
            Check(!d.B("SpeedTest").IsEnabled, "Speed test requires a fresh calculation");
            d.Box("Offset").Text = "0";
            Check(d.B("SpeedTest").IsEnabled, "Speed test accepts 100K");
            bool cancelled = false;
            try { SpeedTest.Execute(100000, path, DeviceChoice.Cpu, line => {}, new CancellationToken(true)); }
            catch (OperationCanceledException) { cancelled = true; }
            Check(cancelled && !Directory.Exists(path), "Cancelled benchmark starts no child");
            var speed = new SpeedTest(d.Window, 100000, path, DeviceChoice.Cpu);
            speed.Dialog.Show();
            try {
                await speed.RunAsync();
                Check(speed.Last != null && speed.Last.Rate > 0 && speed.Last.Products == 0
                    && d.Data == null && d.Meter == null && Directory.GetFileSystemEntries(path).Length == 0,
                    "Real CPU benchmark leaves no session, digits or graph changes. " +
                    speed.Part<System.Windows.Controls.TextBlock>("Status").Text);
                Check(speed.Summary.StartsWith("PASS") && speed.Summary.Contains("CPU workers") &&
                    speed.Summary.Contains("Computing the series") && speed.Summary.Contains("Converting decimal digits") &&
                    !speed.Summary.Contains(path) && speed.Pair.Visibility == Visibility.Collapsed,
                    "CPU report includes measured stages and omits filesystem paths");
                SnapshotView(speed.Dialog, Path.Combine(previews, "speed.png"));
            } finally { speed.Dialog.Close(); }
            d.Box("Amount").Text = "10M";
        }

        static async Task Exercise(Desktop d, string root, string known, string previews)
        {
            Directory.CreateDirectory(previews);
            d.Window.Width = 1136;
            d.Window.Height = 808;
            d.Root = Path.Combine(root, "PiForge");
            d.Refresh();
            await SpeedChecks(d, root, previews);
            Check(d.Number == Constant.Pi && d.C("FastRam").IsChecked == true &&
                d.T("Space").Text.Contains("RAM"), "New π sessions default to RAM");
            Check(BatchSizing.Fits(10, 15, false, true) == 14 &&
                BatchSizing.Fits(0, 25, true, true) == 22 &&
                BatchSizing.Fits(Session.RamLimit - 5, 1000, false, true) == 5,
                "RAM batch disk allowance accounts for output and switch to checkpoints");
            var launcher = Desktop.YLauncher();
            Check(d.B("YCruncher").IsEnabled && !launcher.UseShellExecute && launcher.CreateNoWindow &&
                launcher.WorkingDirectory == AppDomain.CurrentDomain.BaseDirectory &&
                launcher.FileName == Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "PiForge CPU.exe") &&
                launcher.Arguments.Length == 0, "External 10B helper launches only from the program folder");
            d.Box("Amount").Text = "10B";
            Check(d.B("SpeedTest").IsEnabled, "Speed test accepts 10B");
            Check(d.C("FastRam").Content.ToString().Contains("Hybrid") && d.T("Space").Text.Contains("170 GB")
                && d.T("GPU").Text.Contains("Hybrid"), "Hybrid estimates include the entire 10B output");
            Check(Desktop.HybridBytes(0, Session.HybridLimit, false) == 170000000003L &&
                Desktop.HybridBytes(9000000000L,1000000000L,true) == 241000000001L &&
                d.CheckHybridSpace(0,Session.HybridLimit,170000000003L,true),
                "Manual and automatic batches include scratch plus new output");
            var previousHandler = d.ErrorHandler;
            bool warned = false;
            d.ErrorHandler = ex => warned = ex.Message.Contains("Calculation paused");
            try {
                d.C("Continuous").IsChecked = true;
                Check(!d.CheckHybridSpace(0,Session.HybridLimit,170000000002L,true) &&
                    warned && d.C("Continuous").IsChecked == false, "Low space pauses automatic hybrid batches");
            } finally { d.ErrorHandler = previousHandler; }
            Snapshot(d, Path.Combine(previews,"hybrid.png"));
            d.Box("Amount").Text = "10000000001";
            Check(!d.B("SpeedTest").IsEnabled, "Speed test rejects a count above 10B");
            Check(d.C("FastRam").Visibility == Visibility.Collapsed && d.T("GPU").Text.Contains("Checkpoints"),
                "Above 10B the UI always reports checkpoints");
            d.Box("Amount").Text = "10M";
            Check(BatchSizing.Fits(0,170000000003L,false,true,true) == Session.HybridLimit &&
                BatchSizing.Fits(0,170000000002L,false,true,true) == Session.HybridLimit-1 &&
                BatchSizing.Fits(0,250000000003L,true,true,true) == Session.HybridLimit &&
                BatchSizing.Fits(0,170000000003L,false,true) < Session.HybridLimit &&
                BatchSizing.Fits(0,370000000040L,false,true,true) == Session.HybridLimit+1,
                "Adaptive storage accounts for RAM, hybrid and checkpoint boundaries");
            string ramFile;
            using (var temporary = Session.Create(root,Session.HybridLimit,0,false,Constant.Pi,true)) {
                ramFile = Path.Combine(temporary.Folder, Session.Manifest);
                Check(temporary.StorageOptions(Session.RamLimit) == "" &&
                    temporary.StorageOptions(Session.RamLimit+1) == " --hybrid --work-dir ." &&
                    temporary.StorageOptions(Session.HybridLimit) == " --hybrid --work-dir ." &&
                    temporary.StorageOptions(Session.HybridLimit+1) == " --work-dir .",
                    "Fast sessions select RAM then hybrid then checkpoints by end position");
            }
            using (var restoredFast = Session.Open(ramFile,CancellationToken.None))
                Check(restoredFast.UsesHybrid(restoredFast.Size), "Hybrid storage survives reopening");
            File.WriteAllText(ramFile,"PiForge 4\n10000000000\n0\n0\npi\n1\n6EA366015D68E2066B254C6A3175FF96AB5700441A791B2C348A310D6636EEC0\n");
            using (var oldFast = Session.Open(ramFile,CancellationToken.None))
                Check(oldFast.InRam(Session.RamLimit) && oldFast.StorageOptions(oldFast.Size) == " --work-dir .",
                    "Reopening a 4.0 fast session preserves existing checkpoints");
            var fast = new BatchSizing();
            Check(fast.Next(10000000, 16820000000L, 10000000, Int64.MaxValue, false) == 20000000
                && fast.Next(10000000, 48000000000L, 10000000, Int64.MaxValue, false) == 12500000,
                "Adaptive sizing doubles fast runs and scales growth by measured time");
            Check(fast.Next(75, 61000000000L, 1000, Int64.MaxValue, true) == 75
                && fast.Next(75, 0, 1000, Int64.MaxValue, false) == 75,
                "Slow or unmeasured runs keep their batch size");
            Check(fast.Next(80000000, 100, 1000000000, Int64.MaxValue, false) == 100000000
                && fast.Next(400, 100, Session.Max - 7, Int64.MaxValue, false) == 7
                && fast.Next(400, 100, Session.Max, Int64.MaxValue, false) == 0,
                "Adaptive cap and 10T boundary");
            Check(fast.Next(100, 5000, 100, 250 * 36 + 151, false) == 150
                && fast.Next(100, 5000, 100, 250 * 36 + 151, true) < 100
                && fast.Next(100, 5000, 100, 100, false) == 0,
                "Adaptive workspace budget accounts for precision, verification and output");
            Check(BatchSizing.Parse("2B", "300", "3.14T").Next(100, 1000, 3140000000000L - 19, Int64.MaxValue, false) == 19,
                "Absolute stopping position includes skipped places");
            Check(!d.C("Adaptive").IsChecked.Value, "Adaptive sizing starts off");
            Check(d.T("TotalElapsed").Text == "00:00.000" && d.T("Speed").Text == "—", "Idle total and throughput");
            var rate = new Meter(1000, 9000, false, 0, 0);
            rate.Fraction = .25;
            rate.Tick(.5);
            Check(rate.Rate == 500, "Live rate uses only new batch digits");
            rate.Tick(3.6);
            Check(rate.Rate == 0, "Stalled rate drops to zero after the rolling window");
            rate.Fraction = .5;
            rate.Tick(4.1);
            Check(Math.Abs(rate.Rate - 500) < .001, "Rate resumes after a stall");
            for (int i=1; i<=700; i++) {
                rate.Fraction = .5 + .0005 * i;
                rate.Tick(4.1 + i * .2);
            }
            Check(Math.Abs(rate.Rate - 2.5) < .001, "Graph compression leaves live speed unchanged");
            rate.Finish(200);
            Check(rate.Rate == 5 && Desktop.RateText(rate.Rate) == "5.00", "Completed rate uses checked batch size over elapsed time");
            Check(d.T("Elapsed").Text == "00:00.000" && d.T("Eta").Text == "—", "Idle clocks");
            Check(Desktop.Clock(.001) == "1.000 ms" && Desktop.Clock(1.001) == "00:01.001"
                && Desktop.Clock(12.345) == "00:12.345", "Preserve milliseconds including leading zeros");
            Check(Desktop.DurationNs(999) == "999 ns" && Desktop.DurationNs(1000) == "1.000 µs"
                && Desktop.DurationNs(999999) == "999.999 µs" && Desktop.DurationNs(1000000) == "1.000 ms"
                && Desktop.DurationNs(999999999) == "999.999 ms" && Desktop.DurationNs(1000000000) == "00:01.000",
                "Automatic nanosecond, microsecond, millisecond and second boundaries");
            Check(Desktop.ComputeTime(9870600) == "9,870.600 µs" && Desktop.ComputeTime(99999999) == "99,999.999 µs"
                && Desktop.ComputeTime(100000000) == "100.000 ms" && Desktop.ComputeTime(800) == "800 ns",
                "Show short compute times to the reported nanosecond");
            Check(Desktop.Clock(.0710489) == "71.048 ms" && Desktop.AxisTime(.0710489, .0710489) == "71.048ms"
                && Desktop.AxisTime(59.9999, 59.9999) == "59.999s", "Graph endpoint agrees with the elapsed clock");
            Check(Desktop.Clock(59.9999999) == "00:59.999" && Desktop.Clock(60) == "01:00"
                && Desktop.Clock(61.75) == "01:01" && Desktop.Clock(3600) == "1:00:00", "Minute and hour transitions");
            d.Running = true;
            d.Meter = new Meter(100, 100, false, .25, 100);
            d.Render();
            Check(d.T("Eta").Text == "Measuring…", "Unknown ETA before measurements");
            d.Meter.Feed("@PF1\tseries\tbegin\t0\t100\t0\t0", 0);
            Check(!d.Meter.Tick(.037) && d.Meter.Points.Count == 1, "Fast clock ticks avoid graph rebuilds");
            d.Render();
            Check(d.T("Elapsed").Text == d.T("TotalElapsed").Text, "First batch and total clocks agree");
            Check(d.T("Elapsed").Text == "37.000 ms" && d.Meter.Remaining > 0 && d.Meter.Remaining < 1
                && d.T("Eta").Text == Desktop.Clock(d.Meter.Remaining), "Subsecond elapsed and ETA");
            d.Meter.Finish(.1234);
            d.Render();
            Check(d.T("Elapsed").Text == "123.400 ms" && d.T("Eta").Text == "00:00.000", "Finished subsecond time");
            d.Meter = null;
            d.Running = false;
            d.Refresh();
            await d.Scan();
            Check(d.Device == DeviceChoice.Auto && d.Picker.Items.Contains(DeviceChoice.Cpu)
                && !d.T("Backend").Text.Contains("failed"), "Real engine scan and CPU fallback");
            var cards = new List<DeviceChoice> {
                DeviceChoice.Parse("cuda:0\t16384 MiB\tNVIDIA GeForce RTX 5080 Laptop GPU"),
                DeviceChoice.Parse("cuda:1\t12288 MiB\tNVIDIA GeForce RTX 4070"),
                DeviceChoice.Parse("opencl:0\t24576 MiB\tAMD Radeon RX 7900 XTX"),
                DeviceChoice.Parse("opencl:1\t16384 MiB\tIntel Arc A770")
            };
            d.SetDevices(cards);
            Snapshot(d, Path.Combine(previews,"ready.png"));
            d.Picker.SelectedIndex = 3;
            d.Picker.IsDropDownOpen = true;
            await Task.Delay(150);
            var popup = (System.Windows.Controls.Primitives.Popup)d.Picker.Template.FindName("PART_Popup", d.Picker);
            Check(popup.IsOpen && d.Picker.Items.Count == 6, "Models from CUDA and OpenCL appear together");
            SnapshotView((FrameworkElement)popup.Child, Path.Combine(previews,"devices.png"));
            d.Picker.IsDropDownOpen = false;
            var psi = new ProcessStartInfo { UseShellExecute = false };
            d.Device.Configure(psi);
            Check(psi.Arguments.Trim() == "--gpu-device opencl:0" &&
                psi.EnvironmentVariables["PIFORGE_GPU_SIGNATURE"] == cards[2].Record, "Pin exact card for every batch");
            d.SetDevices(new List<DeviceChoice> { DeviceChoice.Parse("opencl:0\t16384 MiB\tIntel Arc A770") });
            Check(d.Device == cards[2] && d.Picker.SelectedItem == cards[2], "Keep the missing model selected");
            Check(!d.B("Run").IsEnabled && !d.B("SpeedTest").IsEnabled, "Block a replacement model at the same ID");
            d.Picker.SelectedItem = DeviceChoice.Auto;
            Check(d.B("Run").IsEnabled, "Can switch away from a disconnected GPU");
            cards.Add(DeviceChoice.Parse("cuda:2\t12288 MiB\tNVIDIA GeForce RTX 4070"));
            d.SetDevices(cards);
            d.Picker.SelectedIndex = 5;
            d.SetDevices(cards);
            Check(d.Device.Id == "cuda:2" && d.Device.Label != cards[1].Label, "Refresh distinguishes identical model names");
            d.Picker.SelectedIndex = 1;
            Check(Session.Parse("3.14T", false) == 3140000000000, "Exact large offset");
            Check(Session.Parse("1B", false) == 1000000000, "Billion shortcut");
            d.Box("Amount").Text = "1.1";
            Check(!d.B("Run").IsEnabled, "Invalid sizes cannot start");
            d.Box("Amount").Text = "10M";
            d.C("Continuous").IsChecked = true;
            d.Running = true;
            d.Meter = new Meter(10000000,0,false,0,0);
            var m = d.Meter;
            m.Feed("CUDA / NVIDIA GeForce RTX 5080 Laptop GPU  |  test", 0);
            Action<string,string,long,long,double> feed = (code,state,count,total,sec) =>
                m.Feed("@PF1\t" + code + "\t" + state + "\t" + count + "\t" + total + "\t119\t346000000", sec);
            feed("series","begin",0,100,0);
            for (int i=1;i<=30;i++) {
                feed("series","tick",i*3,100,i*.16);
                m.Tick(i*.16);
            }
            feed("series","end",100,100,5);
            feed("root","begin",0,0,5);
            for (int i=1;i<=20;i++) m.Tick(5+i*.16);
            feed("root","end",0,0,8.4);
            feed("divide","begin",0,0,8.4);
            for (int i=1;i<=10;i++) m.Tick(8.4+i*.16);
            m.Tick(10.123);
            Check(m.Remaining > 0 && m.Fraction < 1 && m.Fraction > .5 && m.Converted==0, "Estimated progress is separate from converted digits");
            d.Refresh();
            Check(d.T("Elapsed").Text == "00:10.123" && d.T("Eta").Text == Desktop.Clock(m.Remaining), "Running dashboard clocks");
            Check(d.T("Speed").Text == "≈ " + Desktop.RateText(m.Rate) && m.Rate > 0,
                "Live digits per second is labelled as an estimate");
            d.Box("Offset").Text = d.Meter.End.ToString();
            d.Box("Amount").Text = "25M";
            Check(d.B("ApplySize").IsEnabled && d.T("Goal").Text.Contains("10,000,000"), "Edit leaves the active target untouched");
            d.B("ApplySize").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
            Check(d.T("SizeTitle").Text.Contains("Queued"), "Queued next batch size is visible");
            Snapshot(d, Path.Combine(previews,"running.png"));
            d.Window.Width=960; d.Window.Height=655;
            Snapshot(d, Path.Combine(previews,"compact.png"));
            Console.WriteLine("Compact graph height " + d.U<System.Windows.Controls.Canvas>("Plot").ActualHeight);
            Check(d.U<System.Windows.Controls.Canvas>("Plot").ActualHeight >= 110, "Compact graph fits");
            Check(!d.B("YCruncher").IsEnabled && d.B("YCruncher").ActualWidth > 60 && d.B("CloseApp").ActualWidth >= 40,
                "Compact title bar fits and blocks competing launches during calculation");
            Check(d.U<System.Windows.Controls.ScrollViewer>("OptionsScroll").ScrollableHeight == 0, "Compact options fit");
            Check(d.B("SpeedTest").Visibility == Visibility.Collapsed, "Hide speed test during a batch");
            
            d.Window.Width=1136; d.Window.Height=808;
            d.Running = false;
            d.Meter = null;
            d.Box("Amount").Text = "31";
            d.Box("Offset").Text = "0";
            d.Picker.SelectedItem = DeviceChoice.Cpu;
            d.C("FastRam").IsChecked = false;
            d.C("Verify").IsChecked = true;
            var watch = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(30) };
            watch.Tick += delegate {
                if (d.Data != null && d.Data.Batches >= 2) d.C("Continuous").IsChecked = false;
            };
            watch.Start();
            var running = d.Calculate();
            Check(d.Running && d.Box("Amount").IsEnabled && !d.Box("Offset").IsEnabled, "Only the next amount is editable during a run");
            d.Box("Amount").Text = "50";
            d.B("ApplySize").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
            Check(d.Data.Size == 31 && d.Meter.Size == 31 && d.Box("Offset").Text == "31", "Queued changes cannot alter active batch size");
            await running;
            watch.Stop();
            Check(d.Data.Batches == 2 && d.Data.Size == 50 && d.Data.Saved == 81 && d.Meter.Fraction == 1,
                "Automatic continuation accepts a larger batch");
            Check(d.T("Elapsed").Text == Desktop.Clock(d.Meter.Elapsed) && d.Meter.ComputeNs > 0
                && d.T("EtaTitle").Text == "Compute time" && d.T("Eta").Text == Desktop.ComputeTime(d.Meter.ComputeNs),
                "Completed batch shows measured compute time and full elapsed time");
            Console.WriteLine("50 new digits: " + d.T("Eta").Text + " compute, " + d.T("Elapsed").Text + " elapsed");
            long combined = d.Data.TotalNs;
            var times = d.Data.History();
            Check(times.Length == 2 && times[0].Digits == 50 && times[1].Digits == 31 &&
                times[0].Ns > 0 && times[1].Ns > 0 && times[0].Ns + times[1].Ns == combined,
                "Session total equals the two individual batch times");
            Check(d.T("TotalElapsed").Text == Desktop.Clock(combined / 1e9)
                && d.T("Speed").Text == Desktop.RateText(50 / d.Meter.Elapsed), "Total clock and completed batch throughput");
            d.B("HistoryButton").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
            await Task.Delay(130);
            Check(d.History.IsOpen && d.U<System.Windows.Controls.ListBox>("HistoryRows").Items.Count == 2,
                "Batch history lists both saved durations");
            SnapshotView((FrameworkElement)d.History.Child, Path.Combine(previews,"history.png"));
            d.History.IsOpen = false;
            Check(d.Data.TotalNs == combined, "Idle time does not advance the total");
            string folder = d.Data.Folder;
            Check(File.ReadAllText(d.Data.FileAt(0,31)) == known.Substring(0,33)+"\n", "First verified file includes 3.");
            Check(File.ReadAllText(d.Data.Last) == known.Substring(33,50)+"\n", "Next segment starts at place 32 with a zero");
            Check(File.Exists(Path.Combine(folder,".piforge-v2","Chudnovsky.pfc")), "Reusable checkpoint exists");
            Snapshot(d, Path.Combine(previews,"finished.png"));
            d.Data.Dispose();
            d.Data = null;
            await d.Load(Path.Combine(folder,Session.Manifest));
            Check(!d.Data.FastRam && d.C("FastRam").IsChecked == false, "Checkpoint mode survives reopening");
            Check(d.Data.TotalNs == combined && d.Data.MissingTimes == 0
                && d.T("TotalElapsed").Text == Desktop.Clock(combined / 1e9), "Restored total and individual timings");
            Check(d.Data.Next == 81 && d.Data.Saved == 81 && d.Box("Amount").Text == "50"
                && d.Data.Preview() == known.Substring(33,50) && !d.C("Continuous").IsChecked.Value,
                "Reopen mixed sizes at the exact next digit");
            d.Box("Amount").Text = "10T";
            Check(!d.B("Run").IsEnabled, "Changed size must fit the remaining range");
            d.Box("Amount").Text = "17";
            Check(d.B("Run").IsEnabled && d.Box("Amount").IsEnabled, "Can resize a reopened session");
            var resumed = d.Calculate();
            Check(d.Meter.PriorNs == combined && d.Meter.Rate == -1 && d.T("TotalElapsed").Text == Desktop.Clock(combined / 1e9),
                "Starting next batch resets its speed and preserves accumulated time");
            await resumed;
            Check(d.Data.TotalNs == combined + d.Data.LastNs, "Resumed batch added exactly once");
            Check(File.ReadAllText(d.Data.Last) == known.Substring(83,17)+"\n" && d.Data.Saved == 98, "Smaller batch after restart");
            d.C("Continuous").IsChecked = true;
            d.Box("Amount").Text = "29";
            var changing = d.Calculate();
            d.Box("Amount").Text = "4";
            await changing;
            Check(d.Data.Batches == 4 && d.Data.Saved == 127 && d.C("Continuous").IsChecked != true,
                "Unapplied input pauses automatic continuation at a safe boundary");
            Check(File.ReadAllText(d.Data.Last) == known.Substring(100,29)+"\n" && d.Data.Preview() == known.Substring(100,29),
                "Manual increase preserves previous output and preview");
            string first = d.Data.FileAt(0,31);
            string last = d.Data.Last;
            d.Data.Dispose();
            d.Data = null;
            string middle = Directory.GetFiles(folder, "pi-00000000000032-*.txt")[0];
            File.Move(middle, middle + ".missing");
            bool missing = false;
            try { using (Session.Open(Path.Combine(folder,Session.Manifest), CancellationToken.None)) {} }
            catch (InvalidDataException) { missing = true; }
            File.Move(middle + ".missing", middle);
            Check(missing, "A gap between different sized batches blocks resume");
            using (var read = Session.Open(Path.Combine(folder,Session.Manifest), CancellationToken.None)) {
                Check(read.Saved == 127 && read.Batches == 4 && read.Next == 127 && read.Size == 29,
                    "Rebuild mixed-size totals from checked ranges");
            }
            byte[] damaged = File.ReadAllBytes(last);
            damaged[0] = (byte)'x';
            File.WriteAllBytes(last, damaged);
            bool caught = false;
            try { using (Session.Open(Path.Combine(folder,Session.Manifest), CancellationToken.None)) {} }
            catch (InvalidDataException) { caught = true; }
            Check(caught, "Changed output blocks resume");
            d.Box("Amount").Text = "50";
            d.Box("Offset").Text = "0";
            d.C("Verify").IsChecked = false;
            await d.Calculate();
            Check(d.Data.Saved == 50 && d.Data.Preview() == known.Substring(2,50)
                && d.Meter.ComputeNs > 0 && d.Meter.ComputeNs <= d.Meter.Elapsed * 1e9
                && d.T("Eta").Text == Desktop.ComputeTime(d.Meter.ComputeNs)
                && d.T("Eta").ToolTip.ToString().Contains(" ns"), "Fresh 50-digit run has separate timings and correct output");
            Console.WriteLine("50 digits from zero: " + d.Meter.ComputeNs + " ns measured, "
                + d.T("Eta").Text + " compute, " + d.T("Elapsed").Text + " full batch");
            Snapshot(d, Path.Combine(previews,"short.png"));
            d.B("New").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
            d.Box("Amount").Text = "10";
            d.B("Limits").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
            await Task.Delay(110);
            Check(d.Sizing.IsOpen && d.Box("MaxDigits").Text == "100M" && d.Box("GrowSeconds").Text == "60",
                "Adaptive limits popup shows defaults");
            SnapshotView((FrameworkElement)d.Sizing.Child, Path.Combine(previews,"limits.png"));
            d.Box("MaxDigits").Text = "35";
            d.Box("GrowSeconds").Text = "0";
            d.B("SaveLimits").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
            Check(d.Sizing.IsOpen && d.Plan.Maximum == 100000000, "Reject invalid adaptive settings without applying a partial change");
            d.Box("GrowSeconds").Text = "60";
            d.Box("StopPosition").Text = "109";
            d.B("SaveLimits").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
            Check(!d.Sizing.IsOpen && d.C("Adaptive").IsChecked.Value && d.Box("Amount").Text == "10",
                "First batch honors the typed count");
            await d.Calculate();
            Check(d.Data.Batches == 1 && d.Box("Amount").Text == "20" && d.Meter.Size == 10 &&
                d.T("SizeTitle").Text.Contains("Adaptive"), "Manual continuation suggests a larger batch without starting it");
            Snapshot(d, Path.Combine(previews,"adaptive.png"));
            d.C("Adaptive").IsChecked = false;
            Check(d.Box("Amount").Text == "10", "Turning off adaptive sizing restores the fixed count");
            d.C("Adaptive").IsChecked = true;
            d.C("Continuous").IsChecked = true;
            var guard = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(40) };
            guard.Tick += delegate { if (d.Data.Batches > 5) d.C("Continuous").IsChecked = false; };
            guard.Start();
            await d.Calculate();
            guard.Stop();
            Check(d.Data.FastRam && !Directory.Exists(Path.Combine(d.Data.Folder, ".piforge-v2")),
                "Fast RAM mode does not create a checkpoint folder");
            var adaptive = d.Data.History();
            Check(d.Data.Next == 109 && adaptive.Length == 5 && adaptive[4].Digits == 10 && adaptive[3].Digits == 20
                && adaptive[2].Digits == 35 && adaptive[1].Digits == 35 && adaptive[0].Digits == 9,
                "Adaptive continuation follows 10, 20, 35, 35, 9 and lands at 109");
            Check(!d.B("Run").IsEnabled && !d.C("Continuous").IsChecked.Value && d.T("Space").Text.Contains("Target reached"),
                "Adaptive completion stops automatically at the exact target");
            long offset = 0;
            for (int i = adaptive.Length - 1; i >= 0; --i) {
                long count = adaptive[i].Digits;
                Check(File.ReadAllText(d.Data.FileAt(offset,count)) == (offset == 0 ? "3." : "") +
                    known.Substring((int)offset + 2,(int)count) + "\n", "Adaptive digits verified after " + offset);
                offset += count;
            }
            string adaptivePath = Path.Combine(d.Data.Folder, Session.Manifest);
            d.Data.Dispose();
            d.Data = null;
            await d.Load(adaptivePath);
            Check(d.Data.Next == 109 && !d.C("Adaptive").IsChecked.Value && !d.C("Continuous").IsChecked.Value,
                "Adaptive session reopens with no unrequested computation");
            d.C("Adaptive").IsChecked = true;
            Check(d.Box("Amount").Text == "18", "Reopened session reuses recorded batch time");
            var overriding = d.Calculate();
            d.Box("Amount").Text = "13";
            d.B("ApplySize").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
            await overriding;
            Check(d.Box("Amount").Text == "13" && d.Data.Next == 127, "Manual next batch overrides adaptive sizing once");
            await d.Calculate();
            Check(d.Data.Next == 140 && d.Box("Amount").Text == "26", "Automatic growth resumes after manual override");
            d.Data.Dispose();
            d.Data = null;
            string legacy, oldTime, corruptTime;
            using (var fixedSize = Session.Create(root, 11, 31, false)) {
                legacy = Path.Combine(fixedSize.Folder, Session.Manifest);
                for (int i = 0; i < 2; i++) fixedSize.Run(DeviceChoice.Cpu, null, line => {}, CancellationToken.None);
                oldTime = fixedSize.TimePath(fixedSize.FileAt(31));
                corruptTime = fixedSize.TimePath(fixedSize.Last);
            }
            // A genuine v3 manifest has no constant or memory-mode fields.
            File.WriteAllText(legacy, "PiForge 3\n11\n31\n0\n6FA6C4E857089E8914B9E3EBB67754EBD75C1639431AD579BCD2E51F543CBAB6\n");
            File.Delete(oldTime);
            File.WriteAllText(corruptTime, "1000");
            using (var restored = Session.Open(legacy, CancellationToken.None)) {
                Check(restored.Number == Constant.Pi && !restored.FastRam && restored.Next == 53 && restored.Saved == 22, "Read earlier fixed-size sessions with an offset");
                Check(restored.TotalNs == 0 && restored.MissingTimes == 2,
                    "Missing and corrupt timing records leave verified digits intact");
                restored.SetSize(50);
                restored.Run(DeviceChoice.Cpu, null, line => {}, CancellationToken.None);
                Check(restored.TotalNs == restored.LastNs && restored.TotalNs > 0 && restored.MissingTimes == 2,
                    "Only known durations count toward the restored total");
                Check(restored.Next == 103 && restored.Saved == 72 && restored.Preview() == known.Substring(55,50),
                    "Resize an earlier session without changing its starting offset");
            }
            using (var other = Session.Create(root,100,31,true)) {
                bool signal = false;
                other.Run(DeviceChoice.Cpu, first, line => {
                    if (line.StartsWith("@PF1\tdecimal\tend\t100\t100\t")) signal = true;
                }, CancellationToken.None);
                Check(signal && File.ReadAllText(other.Last) == known.Substring(33,100)+"\n", "Prefix input and measured decimal count");
                long savedTime = other.TotalNs;
                bool aborted = false;
                try { other.Run(DeviceChoice.Cpu, null, line => {}, new CancellationToken(true)); }
                catch (OperationCanceledException) { aborted = true; }
                Check(aborted && other.Batches == 1 && other.TotalNs == savedTime, "Cancelled run leaves saved total unchanged");
                File.WriteAllText(other.FileAt(other.Next), "existing");
                try { other.Run(DeviceChoice.Cpu, null, line => {}, CancellationToken.None); } catch (IOException) {}
                Check(other.TotalNs == savedTime && other.Batches == 1 && File.ReadAllText(other.FileAt(other.Next))=="existing", "No overwrite or false progress");
            }
            d.B("New").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
            d.SetPrefix(first);
            d.C("Verify").IsChecked = true;
            // A pinned GPU must have no effect on CPU-only constants.
            d.SetDevices(cards);
            d.Picker.SelectedIndex = 1;
            foreach (var number in Constant.All) {
                if (number == Constant.Pi) continue;
                var button = d.U<System.Windows.Controls.RadioButton>("Select_" + number.Id);
                button.IsChecked = true;
                Check(d.Number == number && d.Prefix == null && d.C("Verify").IsChecked == false &&
                    !d.Picker.IsEnabled && d.C("FastRam").IsChecked == true && !d.C("FastRam").IsEnabled &&
                    d.T("Digits").Text.StartsWith(number.Reference.Substring(0,2)) &&
                    d.T("PreviewTitle").Text.Contains(number.Label), number.Label + " isolated controls and preview");
                d.Box("Offset").Text = "99999990";
                d.Box("Amount").Text = "10";
                Check(d.B("Run").IsEnabled, number.Id + " exact 100M boundary");
                d.Box("Amount").Text = "11";
                Check(!d.B("Run").IsEnabled, number.Id + " count limit includes skipped digits");
                d.Box("Offset").Text = "0";
                d.Box("Amount").Text = "60";
                if (number.Id == "ln2") Snapshot(d, Path.Combine(previews,"constant.png"));
                await d.Calculate();
                Check(!button.IsEnabled && d.Data.Number == number && d.Meter.ComputeNs > 0 &&
                    Path.GetFileName(d.Data.Last).StartsWith(number.Id + "-") &&
                    File.ReadAllText(d.Data.Last) == number.Reference.Substring(0,62) + "\n",
                    number.Label + " measured first batch matches 60 places");
                string path = Path.Combine(d.Data.Folder, Session.Manifest);
                d.B("New").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
                d.U<System.Windows.Controls.RadioButton>("Select_pi").IsChecked = true;
                await d.Load(path);
                Check(button.IsChecked == true && d.Data.Number == number && d.Data.Saved == 60 &&
                    d.T("Digits").Text.Replace(" ", "").Replace("\n", "") == number.Reference.Substring(2,60),
                    number.Label + " reopen restores the correct constant and digits");
                d.Box("Amount").Text = "40";
                await d.Calculate();
                Check(d.Data.Saved == 100 && File.ReadAllText(d.Data.Last) == number.Reference.Substring(62) + "\n",
                    number.Label + " continuation completes all 100 known places");
                d.B("New").RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Button.ClickEvent));
            }
            d.U<System.Windows.Controls.RadioButton>("Select_pi").IsChecked = true;
            Check(d.Picker.IsEnabled && d.Device.Id == cards[0].Id && d.T("PreviewTitle").Text.Contains("π"),
                "Switching back to π restores GPU selection");
        }

        [STAThread]
        public static int Main(string[] args)
        {
            string temp = Path.Combine(Path.GetTempPath(), "PiForge UI " + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(temp);
            try {
                var app = new Application();
                var d = new Desktop(false);
                d.ErrorHandler = error => { throw new Exception("Unexpected app error", error); };
                d.Window.ContentRendered += async delegate {
                    try {
                        await Exercise(d, temp, File.ReadAllText(args[0]), args[1]);
                        app.Shutdown(0);
                    } catch (Exception ex) {
                        Console.Error.WriteLine(ex);
                        app.Shutdown(1);
                    }
                };
                return app.Run(d.Window);
            } catch (Exception e) { Console.Error.WriteLine(e); return 1; }
            finally { try { Directory.Delete(temp,true); } catch (IOException) {} }
        }
    }
}
