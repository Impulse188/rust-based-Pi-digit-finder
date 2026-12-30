using System;
using System.ComponentModel;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Shell;
using System.Windows.Threading;
using Microsoft.Win32;

[assembly: AssemblyVersion("4.2.1.0")]
[assembly: InternalsVisibleTo("Desktop.Tests")]
namespace PiForge
{
    internal static class Program
    {
        [STAThread]
        public static int Main()
        {
            try {
                var app = new Application();
                var desktop = new Desktop();
                return app.Run(desktop.Window);
            } catch (Exception e) {
                MessageBox.Show(e.GetBaseException().Message, "PiForge", MessageBoxButton.OK, MessageBoxImage.Error);
                return 1;
            }
        }
    }

    internal sealed class Desktop
    {
        internal readonly Window Window;
        internal Session Data;
        internal Meter Meter;
        internal DeviceChoice Device = DeviceChoice.Auto;
        internal ComboBox Picker { get { return U<ComboBox>("Devices"); } }
        bool scanning;
        DeviceChoice unavailable;
        int gpuEntries;
        string scanError;
        internal string Root, Prefix;
        internal bool Running, Loading;
        readonly Stopwatch clock = new Stopwatch();
        readonly DispatcherTimer timer = new DispatcherTimer();
        CancellationTokenSource cancel;
        bool closing, asking, sizePending;
        bool writingSize, manualSize, suggested;
        string sizingMessage;
        internal BatchSizing Plan = new BatchSizing();
        bool Adaptive { get { return C("Adaptive").IsChecked == true; } }
        internal System.Windows.Controls.Primitives.Popup Sizing
        {
            get { return U<System.Windows.Controls.Primitives.Popup>("Sizing"); }
        }
        double previous;
        long previousEnd;
        long target = 10000000;
        string currentStage = "Ready to calculate";
        internal Constant Number = Constant.Pi;
        bool Pi { get { return Number == Constant.Pi; } }
        long EndLimit { get { return Pi ? Session.Max : Session.OtherLimit; } }
        long Stop { get { return Adaptive ? Math.Min(Plan.Stop, EndLimit) : EndLimit; } }
        bool Ram(long end) { return C("FastRam").IsChecked == true && end <= Session.RamLimit; }
        bool Hybrid(long end)
        {
            return Data != null ? Data.UsesHybrid(end) : Pi && C("FastRam").IsChecked == true &&
                end > Session.RamLimit && end <= Session.HybridLimit;
        }

        internal static ProcessStartInfo YLauncher()
        {
            string dir = AppDomain.CurrentDomain.BaseDirectory;
            return new ProcessStartInfo(Path.Combine(dir, "PiForge CPU.exe")) {
                WorkingDirectory = dir, UseShellExecute = false, CreateNoWindow = true
            };
        }

        static readonly CultureInfo En = CultureInfo.InvariantCulture;
        static readonly Brush Mint = ColorOf("#59E4C1"), Muted = ColorOf("#A1AEC4"),
            Pink = ColorOf("#FF9E9E"), Dark = ColorOf("#10201F"), Coral = ColorOf("#472730");
        static Brush ColorOf(string hex)
        {
            var brush = (SolidColorBrush)new BrushConverter().ConvertFromString(hex);
            brush.Freeze();
            return brush;
        }
        internal T U<T>(string name) where T : FrameworkElement { return (T)Window.FindName(name); }
        internal Button B(string n) { return U<Button>(n); }
        internal CheckBox C(string n) { return U<CheckBox>(n); }
        internal TextBox Box(string n) { return U<TextBox>(n); }
        internal TextBlock T(string n) { return U<TextBlock>(n); }
        static string N(long n) { return n.ToString("N0", En); }

        internal Desktop(bool scanDevices = true)
        {
            var asm = typeof(Desktop).Assembly;
            using (var stream = asm.GetManifestResourceStream("PiForge.UI")) Window = (Window)XamlReader.Load(stream);
            foreach (var item in Constant.All) {
                U<RadioButton>("Select_" + item.Id).Checked += delegate {
                    Number = item;
                    if (Loading) return;
                    if (Prefix != null) SetPrefix(null);
                    if (!Pi) {
                        C("Verify").IsChecked = false;
                        C("FastRam").IsChecked = true;
                    }
                    previous = previousEnd = 0;
                    PreviewReference();
                    PickDevice(Device);
                    Refresh();
                };
            }
            WindowChrome.SetWindowChrome(Window, new WindowChrome {
                CaptionHeight = 57, GlassFrameThickness = new Thickness(0),
                ResizeBorderThickness = new Thickness(6), CornerRadius = new CornerRadius(0),
                UseAeroCaptionButtons = false
            });
            Window.MinWidth = Math.Min(Window.MinWidth, Math.Max(480, SystemParameters.WorkArea.Width - 12));
            Window.MinHeight = Math.Min(Window.MinHeight, Math.Max(320, SystemParameters.WorkArea.Height - 12));
            Window.Width = Math.Max(Window.MinWidth, Math.Min(1136, SystemParameters.WorkArea.Width - 12));
            Window.Height = Math.Max(Window.MinHeight, Math.Min(808, SystemParameters.WorkArea.Height - 12));
            Window.SizeChanged += delegate { Adapt(); };
            Window.StateChanged += delegate {
                bool max = Window.WindowState == WindowState.Maximized;
                B("Maximize").Content = max ? "\uE923" : "\uE922";
                U<Border>("Frame").Padding = new Thickness(max ? 7 : 0);
                Adapt();
            };
            B("CloseApp").Click += delegate { Window.Close(); };
            B("Minimize").Click += delegate { Window.WindowState = WindowState.Minimized; };
            B("Maximize").Click += delegate {
                Window.WindowState = Window.WindowState == WindowState.Maximized ? WindowState.Normal : WindowState.Maximized;
            };
            Window.Closing += Closing;
            History.PlacementTarget = B("HistoryButton");
            B("HistoryButton").Click += delegate {
                RefreshHistory();
                History.IsOpen = true;
            };
            B("CloseHistory").Click += delegate { History.IsOpen = false; };
            Window.Closed += delegate { timer.Stop(); if (Data != null) Data.Dispose(); };
            Root = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.MyDocuments), "PiForge");
            B("Browse").Click += delegate {
                using (var dlg = new System.Windows.Forms.FolderBrowserDialog()) {
                    dlg.Description = "Select a parent folder for new PiForge sessions";
                    dlg.SelectedPath = Root;
                    if (dlg.ShowDialog() == System.Windows.Forms.DialogResult.OK) { Root = dlg.SelectedPath; Refresh(); }
                }
            };
            B("OpenFolder").Click += delegate {
                try {
                    string dir = Data == null ? Root : Data.Folder;
                    Directory.CreateDirectory(dir);
                    Process.Start(new ProcessStartInfo("explorer.exe", "\"" + dir + "\"") { UseShellExecute = false });
                } catch (Exception e) { Error(e); }
            };
            B("YCruncher").Click += delegate {
                try {
                    var helper = YLauncher();
                    if (!File.Exists(helper.FileName))
                        throw new FileNotFoundException("Extract PiForge CPU.exe from the Windows ZIP beside PiForge Desktop.exe.");
                    var process = Process.Start(helper);
                    if (process != null) process.Dispose();
                } catch (Exception e) { Error(e); }
            };
            B("OpenSession").Click += async delegate {
                var picker = new OpenFileDialog { Title = "Open a saved session", Filter = "PiForge session|session.piforge" };
                if (Directory.Exists(Root)) picker.InitialDirectory = Root;
                if (picker.ShowDialog(Window) == true) await Load(picker.FileName);
            };
            B("UsePrefix").Click += delegate {
                try {
                    if (Prefix != null) { SetPrefix(null); return; }
                    var dlg = new OpenFileDialog { Title = "Choose a file beginning with 3.", Filter = "Digit file|*.txt|All files|*.*" };
                    if (dlg.ShowDialog(Window) == true) SetPrefix(dlg.FileName);
                } catch (Exception e) { Error(e); }
            };
            B("New").Click += delegate { Reset(); };
            B("SpeedTest").Click += delegate {
                if (!B("SpeedTest").IsEnabled || Running || Loading || Data != null || !Pi) return;
                try {
                    var test = new SpeedTest(Window, Session.Parse(Box("Amount").Text, false), Root, Device);
                    test.Dialog.ShowDialog();
                } catch (Exception ex) { Error(ex); }
            };
            B("Run").Click += async delegate {
                if (Running) AskStop(false);
                else if (Loading) cancel.Cancel();
                else await Calculate();
            };
            foreach (Button btn in U<Panel>("Presets").Children) {
                Button preset = btn;
                btn.Click += delegate {
                    Box("Amount").Text = (string)preset.Content;
                    ApplySize();
                };
            }
            Box("Amount").TextChanged += delegate {
                if (writingSize) return;
                manualSize = true;
                suggested = false;
                sizingMessage = null;
                sizePending = Running;
                Refresh();
            };
            Sizing.PlacementTarget = B("Limits");
            B("Limits").Click += delegate {
                Box("MaxDigits").Text = BatchSizing.Count(Plan.Maximum);
                Box("GrowSeconds").Text = Plan.GrowBelow.ToString(En);
                Box("StopPosition").Text = Plan.Stop == Session.Max ? "" : BatchSizing.Count(Plan.Stop);
                T("LimitHint").Text = "The last batch can be smaller to reach this position exactly. Include skipped digits.";
                T("LimitHint").Foreground = Muted;
                B("SaveLimits").Content = Adaptive ? "Apply limits" : "Apply and enable";
                Sizing.IsOpen = true;
            };
            B("CancelLimits").Click += delegate { Sizing.IsOpen = false; };
            B("SaveLimits").Click += delegate {
                try {
                    var choice = BatchSizing.Parse(Box("MaxDigits").Text, Box("GrowSeconds").Text, Box("StopPosition").Text);
                    long start = Running && Meter != null ? Meter.End : Data == null ?
                        Session.Parse(Box("Offset").Text, true) : Data.Next;
                    if (Box("StopPosition").Text.Trim().Length != 0 && choice.Stop > EndLimit)
                        throw new FormatException("Maximum stopping position for " + Number.Label + " is 100M.");
                    if (choice.Stop <= start && start < EndLimit)
                        throw new FormatException("Choose a stopping position beyond " + N(start) + ".");
                    Plan = choice;
                    Sizing.IsOpen = false;
                    if (Adaptive) Suggest(); else C("Adaptive").IsChecked = true;
                } catch (FormatException ex) {
                    T("LimitHint").Text = ex.Message;
                    T("LimitHint").Foreground = Pink;
                }
            };
            C("Adaptive").Checked += delegate { Suggest(); };
            C("Adaptive").Unchecked += delegate {
                sizingMessage = null;
                if (suggested && Data != null && Data.LastSize > 0) FillSize(Data.LastSize, false);
                Refresh();
            };
            B("ApplySize").Click += delegate { ApplySize(); };
            Box("Amount").KeyDown += (sender, e) => {
                if (e.Key == System.Windows.Input.Key.Enter && Running) {
                    ApplySize();
                    e.Handled = true;
                }
            };
            Box("Offset").TextChanged += delegate { Refresh(); };
            C("Verify").Click += delegate { Refresh(); };
            C("FastRam").Click += delegate { Refresh(); };
            C("Continuous").Checked += delegate { Hint(); };
            C("Continuous").Unchecked += delegate { Hint(); };
            Picker.SelectionChanged += delegate {
                var choice = Picker.SelectedItem as DeviceChoice;
                if (choice != null) { PickDevice(choice); Refresh(); }
            };
            SetDevices(new List<DeviceChoice>());
            B("Rescan").Click += async delegate { await Scan(); };
            if (scanDevices) Window.Loaded += async delegate { await Scan(); };
            U<Canvas>("Plot").SizeChanged += delegate { Draw(); };
            U<Border>("TrackBar").SizeChanged += delegate { Render(); };
            timer.Tick += delegate {
                if (Meter == null || !clock.IsRunning) return;
                // Read the stopwatch directly. A late UI tick must never lose time.
                bool redraw = Meter.Tick(((double)clock.ElapsedTicks / Stopwatch.Frequency));
                if (redraw) Render();
                else RenderClocks();
                bool precise = Meter.Elapsed < 60 || (Meter.Remaining >= 0 && Meter.Remaining < 60);
                var interval = TimeSpan.FromMilliseconds(precise ? 33 : 150);
                if (timer.Interval != interval) timer.Interval = interval;
            };
            Reset();
        }

        void Adapt()
        {
            double inset = Window.WindowState == WindowState.Maximized ? 14 : 0;
            double width = Window.ActualWidth - inset, height = Window.ActualHeight - inset;
            if (height < 1 || width < 1) return;
            double scale = Math.Min(1, Math.Min(width / 944, height / 640));
            U<Grid>("Surface").LayoutTransform = new ScaleTransform(scale, scale);
            height /= scale;
            bool narrow = width / scale < 1030;
            T("OpenTitle").Text = narrow ? "Open" : "Open session";
            T("NewTitle").Text = narrow ? "New" : "New session";
            bool compact = height < 780;
            bool shortView = height < 725;
            U<Border>("ControlsCard").Padding = new Thickness(21, compact ? 13 : 20, 21, compact ? 13 : 20);
            U<DockPanel>("Actions").Margin = new Thickness(0, compact ? 10 : 18, 0, 0);
            U<StackPanel>("Heading").Visibility = compact ? Visibility.Collapsed : Visibility.Visible;
            T("ContinueHint").Visibility = shortView ? Visibility.Collapsed : Visibility.Visible;
            T("VerifyHint").Visibility = shortView || !Pi ? Visibility.Collapsed : Visibility.Visible;
            T("SaveLabel").Visibility = shortView ? Visibility.Collapsed : Visibility.Visible;
            double gap = Math.Floor(Math.Min(22, Math.Max(4, (height - (shortView ? 610 : compact ? 672 : 722)) / (compact ? 9 : 10))));
            U<StackPanel>("Heading").Margin = new Thickness(0, 0, 0, gap);
            U<DockPanel>("StartLabel").Margin = new Thickness(0, gap, 0, 6);
            U<StackPanel>("DeviceOptions").Margin = C("Verify").Margin = C("Continuous").Margin =
                U<Grid>("AdaptiveRow").Margin = new Thickness(0, gap, 0, 0);
            U<Border>("Rule1").Margin = U<Border>("Rule2").Margin = new Thickness(0, gap, 0, gap);
            var results = U<Grid>("Results").RowDefinitions;
            results[0].Height = new GridLength(compact ? 193 : 241);
            results[1].Height = results[3].Height = new GridLength(compact ? 10 : 16);
            results[4].Height = new GridLength(compact ? 112 : 139);
            U<Border>("RunCard").Padding = compact ? new Thickness(22, 11, 22, 11) : new Thickness(24,20,24,20);
            U<Border>("DigitCard").Padding = compact ? new Thickness(22, 6, 22, 8) : new Thickness(24,14,24,16);
            U<Border>("ChartCard").Padding = compact ? new Thickness(22, 10, 22, 10) : new Thickness(24,16,24,12);
            U<Grid>("Summary").RowDefinitions[1].Height = new GridLength(compact ? 54 : 67);
            U<Grid>("Summary").RowDefinitions[2].Height = new GridLength(compact ? 17 : 24);
            U<Panel>("Statistics").Margin = new Thickness(0, compact ? 10 : 18, 0, 0);
        }

        void FillSize(long count, bool automatic)
        {
            writingSize = true;
            try { Box("Amount").Text = automatic ? BatchSizing.Count(count) : count.ToString(En); }
            finally { writingSize = false; }
            manualSize = sizePending = false;
            suggested = automatic;
        }

        void ResetSizing()
        {
            Sizing.IsOpen = false;
            suggested = manualSize = sizePending = false;
            sizingMessage = null;
            Plan = new BatchSizing();
            C("Adaptive").IsChecked = false;
        }

        // Recalculate only from a fully published batch. A queued manual
        // edit is consumed once, and the following decision uses its timing.
        void Suggest()
        {
            sizingMessage = null;
            if (Adaptive && !manualSize && !sizePending && Data != null && Data.LastSize > 0 &&
                (Meter == null || Meter.Fraction == 1)) {
                if (Data.Next >= Stop) {
                    C("Continuous").IsChecked = false;
                } else {
                    try {
                        long free = AvailableSpace(Data.Folder);
                        long next = Math.Min(EndLimit - Data.Next, Plan.Next(Data.LastSize, Data.LastNs, Data.Next, free, Data.Verify, Data.FastRam, Data.HybridEnabled));
                        if (next > 0) FillSize(next, true);
                        else sizingMessage = "Paused. Not enough estimated workspace.";
                    } catch (IOException) { sizingMessage = "Paused. Could not check free space."; }
                      catch (UnauthorizedAccessException) { sizingMessage = "Paused. Could not check free space."; }
                    if (sizingMessage != null) C("Continuous").IsChecked = false;
                }
            }
            Refresh();
        }

        void ApplySize()
        {
            manualSize = true;
            suggested = false;
            if (!Running || B("ApplySize").IsEnabled) sizePending = false;
            Refresh();
        }

        void Hint()
        {
            T("ContinueHint").Text = C("Continuous").IsChecked == true ?
                (sizePending ? "Apply to continue automatically" : Adaptive && Stop < Session.Max ?
                    "Stop at place " + BatchSizing.Count(Stop) : "Repeat until you switch this off") :
                "Stop after this batch";
        }

        internal void SetPrefix(string path)
        {
            long count = path == null ? 0 : Session.PrefixCount(path);
            Prefix = path;
            Box("Offset").IsReadOnly = path != null;
            Box("Offset").Text = count.ToString(En);
            Box("Offset").ToolTip = path ?? "Skip this many digits after the decimal point";
            B("UsePrefix").Content = path == null ? "Use file" : "Remove file";
            Refresh();
        }

        void Reset()
        {
            if (Data != null) Data.Dispose();
            Data = null;
            Meter = null;
            History.IsOpen = false;
            currentStage = "Ready to calculate";
            ResetSizing();
            previous = previousEnd = 0;
            SetPrefix(null);
            C("FastRam").IsChecked = true;
            C("Continuous").IsChecked = false;
            Hint();
            PreviewReference();
            PickDevice(Device);
            Refresh();
        }

        internal async Task Scan()
        {
            if (scanning || Running || Loading) return;
            scanning = true;
            Refresh();
            B("Rescan").IsEnabled = false;
            T("ScanText").Text = "Scanning…";
            scanError = null;
            try {
                var cards = await Task.Run(() => DeviceChoice.Scan());
                SetDevices(cards);
            } catch (Exception ex) {
                scanError = ex.GetBaseException().Message;
                SetDevices(new List<DeviceChoice>());
            } finally {
                B("Rescan").IsEnabled = true;
                T("ScanText").Text = "Refresh";
                scanning = false;
                PickDevice(Device);
                Refresh();
            }
        }

        internal void SetDevices(List<DeviceChoice> cards)
        {
            var old = Device;
            var items = new List<DeviceChoice> { DeviceChoice.Auto };
            items.AddRange(cards);
            items.Add(DeviceChoice.Cpu);
            gpuEntries = cards.Count;
            var same = items.Find(c => c.Id == old.Id && c.Record == old.Record);
            unavailable = null;
            if (same == null) {
                // Leave an unavailable choice pinned. The engine rejects it
                // rather than silently running the next batch on another GPU.
                same = unavailable = old;
                items.Insert(1, old);
            }
            Picker.ItemsSource = items;
            Picker.SelectedItem = same;
            // WPF can keep the same object selected through ItemsSource
            // replacement, so a selection change alone cannot update Run.
            PickDevice(same);
            Refresh();
        }

        void PickDevice(DeviceChoice choice)
        {
            if (Device.Id != choice.Id || Device.Record != choice.Record) previous = previousEnd = 0;
            Device = choice;
            Picker.ToolTip = choice.Title + "\n" + choice.Detail;
            if (!Running && !Loading) {
                string status = choice == DeviceChoice.Auto ? "Auto  ·  CPU and GPU calibration" :
                    choice == DeviceChoice.Cpu ? "CPU  ·  Parallel workers" : choice.Title + "  ·  " + choice.Detail;
                if (choice == unavailable) status = "Selected GPU unavailable. Choose another device or refresh.";
                else if (choice != DeviceChoice.Cpu && scanError != null) status = scanError;
                else if (choice == DeviceChoice.Auto && gpuEntries == 0 && !scanning)
                    status = "No dedicated GPU detected  ·  Auto can use the CPU";
                T("Backend").Text = Pi ? status : "CPU  ·  Parallel workers";
            }
        }

        internal static string Bytes(long size)
        {
            string[] units = { "B", "KB", "MB", "GB", "TB", "PB" };
            int j = 0;
            double scaled = size;
            while (scaled >= 1000 && j < units.Length - 1) { scaled /= 1000; ++j; }
            return scaled.ToString("0.##", En) + " " + units[j];
        }

        internal void Refresh()
        {
            bool busy = Running || Loading, unlocked = !busy && Data == null;
            U<StackPanel>("FixedOptions").IsEnabled = unlocked;
            U<Panel>("Constants").IsEnabled = unlocked;
            B("UsePrefix").Visibility = Pi ? Visibility.Visible : Visibility.Collapsed;
            C("Verify").Visibility = Pi ? Visibility.Visible : Visibility.Collapsed;
            T("VerifyHint").Visibility = Pi ? T("ContinueHint").Visibility : Visibility.Collapsed;
            C("FastRam").IsEnabled = Pi && unlocked;
            C("FastRam").Content = Pi ? "Fast RAM mode" : "Fast RAM mode  ·  100M max";
            C("FastRam").Visibility = Visibility.Visible;
            T("ForcedDisk").Visibility = Visibility.Collapsed;
            B("YCruncher").IsEnabled = !busy;
            U<StackPanel>("SizeOptions").IsEnabled = !Loading;
            T("SizeTitle").Text = Data == null && !Running ? "Digits per batch" : "Next batch size";
            T("OffsetTitle").Text = Running ? "Next starts after" : "Start after";
            B("ApplySize").Visibility = sizePending ? Visibility.Visible : Visibility.Collapsed;
            Hint();
            U<StackPanel>("DeviceOptions").IsEnabled = Pi && !busy;
            U<StackPanel>("DeviceOptions").Visibility = Pi ? Visibility.Visible : Visibility.Collapsed;
            U<Border>("CpuNote").Visibility = Pi ? Visibility.Collapsed : Visibility.Visible;
            B("Browse").IsEnabled = C("Verify").IsEnabled = unlocked;
            B("New").IsEnabled = B("OpenSession").IsEnabled = !busy;
            C("Continuous").IsEnabled = !Loading;
            U<Grid>("AdaptiveRow").IsEnabled = !Loading;
            B("Limits").ToolTip = "Maximum " + N(Plan.Maximum) + " digits per batch. Grow below " +
                Plan.GrowBelow + " s. Stop at place " + N(Math.Min(Plan.Stop, EndLimit)) + ".";
            string save = Data == null ? Root : Data.Folder;
            T("SaveName").Text = new DirectoryInfo(save).Name;
            B("Browse").ToolTip = B("OpenFolder").ToolTip = save;
            bool valid = false, fresh = false;
            long size = 0;
            try {
                size = Session.Parse(Box("Amount").Text, false);
                long start = Running && Meter != null ? Meter.End :
                    Data == null ? Session.Parse(Box("Offset").Text, true) : Data.Next;
                fresh = Prefix == null && start == 0;
                if (Pi && start + size > Session.RamLimit) {
                    if (start + size > Session.HybridLimit || (Data != null && !Data.HybridEnabled)) {
                        C("FastRam").Visibility = Visibility.Collapsed;
                        T("ForcedDisk").Visibility = Visibility.Visible;
                        T("ForcedDisk").Text = start + size > Session.HybridLimit ?
                            "Disk checkpoints above 10B" : "Disk checkpoints in this session";
                    } else {
                        C("FastRam").Content = "Hybrid RAM + SSD";
                    }
                }
                if (Data != null && start >= Stop && start <= EndLimit) {
                    T("Space").Text = Running && Meter != null && Meter.Fraction < 1 ?
                        "Final batch  ·  " + BatchSizing.Count(Stop) : "Target reached  ·  " + BatchSizing.Count(Stop);
                    T("Space").Foreground = Mint;
                } else {
                    bool waiting = Adaptive && Running && Meter != null && Meter.Fraction < 1 && !manualSize;
                    if (Adaptive && !waiting && size > Plan.Limit(start) && start < EndLimit)
                        throw new FormatException("Choose at most " + BatchSizing.Count(Plan.Limit(start)) + " or change Limits.");
                    if (sizingMessage != null) throw new FormatException(sizingMessage);
                    if (start >= EndLimit || (!waiting && start > EndLimit - size))
                        throw new FormatException("End position exceeds " + BatchSizing.Count(EndLimit) + " digits.");
                    if (waiting) {
                        T("Space").Text = "Next size after save  ·  Max " + BatchSizing.Count(Math.Min(Plan.Limit(start), EndLimit - start));
                        T("SizeTitle").Text = "Current size  ·  Adaptive";
                    } else {
                        bool hybrid = Hybrid(start + size);
                        long estimate = BatchSizing.Workspace(start + size, C("Verify").IsChecked == true, hybrid);
                        T("Space").Text = hybrid ? "Est. SSD incl. output  ·  " + Bytes(HybridBytes(start, size, C("Verify").IsChecked == true)) :
                            (Ram(start + size) ? "Est. RAM  ·  " : "Est. disk workspace  ·  ") + Bytes(estimate);
                        if (Adaptive && suggested) T("SizeTitle").Text = "Next batch size  ·  Adaptive";
                    }
                    T("Space").Foreground = Muted;
                    valid = true;
                }
            } catch (FormatException e) {
                T("Space").Text = e.Message;
                T("Space").Foreground = Pink;
            }
            B("ApplySize").IsEnabled = valid;
            if (Running && manualSize && !sizePending && valid && Meter != null && size != Meter.Size)
                T("SizeTitle").Text = "Next batch size  ·  Queued";
            // Never relabel the active or completed graph with the next size.
            target = Meter != null ? Meter.Size : valid ? size : 0;
            foreach (Button btn in U<Panel>("Presets").Children) {
                long preset = Session.Parse((string)btn.Content, false);
                btn.IsEnabled = preset <= EndLimit;
                bool active = valid && size == preset;
                btn.Background = active ? ColorOf("#25403F") : ColorOf("#202A39");
                btn.Foreground = active ? Mint : Muted;
            }
            B("Run").IsEnabled = (valid && (!Pi || Device != unavailable)) || busy;
            var speed = B("SpeedTest");
            speed.Visibility = Pi && Data == null && !busy ? Visibility.Visible : Visibility.Collapsed;
            speed.IsEnabled = Pi && unlocked && fresh && !scanning && Device != unavailable && SpeedTest.Supports(size);
            speed.ToolTip = !fresh ? "Remove the prefix and set Start after to 0." :
                scanning ? "Scanning compute devices…" :
                Device == unavailable ? "Choose an available compute device." :
                !SpeedTest.Supports(size) ? "Enter 100K to 10B digits for a speed test." :
                "Time one checked π calculation without saving digits. Uses this size, device and scratch location.";
            B("Run").Background = busy ? Coral : Mint;
            B("Run").Foreground = busy ? Pink : Dark;
            T("RunIcon").Text = busy ? "\uE71A" : "\uE768";
            T("RunLabel").Text = Loading ? "Cancel opening" : Running ? "Stop now" :
                Data == null ? "Start calculation" : Data.Batches == 0 ? "Resume calculation" : "Next batch";
            Render();
        }

        void PreviewReference()
        {
            Preview(Number.Reference.Substring(2), false);
        }

        void Preview(string digits, bool saved)
        {
            T("PreviewTitle").Text = saved ? "Latest saved digits" : "First digits of " + Number.Label;
            T("Range").Text = saved ? N(Data.Next - digits.Length + 1) + " – " + N(Data.Next) : "Reference";
            var text = new StringBuilder();
            if (!saved) text.Append(Number.Reference.Substring(0, 2) + " ");
            for (int i = 0; i < digits.Length; i++) {
                if (i > 0 && i % 50 == 0) text.Append(saved ? "\n" : "\n   ");
                else if (i > 0 && i % 10 == 0) text.Append(' ');
                text.Append(digits[i]);
            }
            T("Digits").Text = text.ToString();
        }

        internal Action<Exception> ErrorHandler { get; set; }
        void Error(Exception e)
        {
            if (ErrorHandler != null) { ErrorHandler(e); return; }
            MessageBox.Show(Window, e.GetBaseException().Message, "PiForge", MessageBoxButton.OK, MessageBoxImage.Warning);
        }

        void Closing(object sender, CancelEventArgs e)
        {
            if (!Running && !Loading) return;
            e.Cancel = true;
            if (Loading) { closing = true; cancel.Cancel(); }
            else AskStop(true);
        }

        void AskStop(bool close)
        {
            if (asking || cancel == null) return;
            asking = true;
            var source = cancel;
            var answer = MessageBox.Show(Window, "Stop this calculation now? Saved batches and completed checkpoints will remain available.",
                "Stop PiForge", MessageBoxButton.YesNo, MessageBoxImage.Question, MessageBoxResult.No);
            asking = false;
            if (answer != MessageBoxResult.Yes) return;
            if (source != cancel) { if (close) Window.Close(); return; }
            closing = close;
            C("Continuous").IsChecked = false;
            source.Cancel();
        }

        internal async Task Load(string path)
        {
            if (Data != null && String.Equals(Path.GetDirectoryName(path), Data.Folder, StringComparison.OrdinalIgnoreCase)) return;
            History.IsOpen = false;
            Loading = true;
            cancel = new CancellationTokenSource();
            currentStage = "Checking saved batches";
            Meter = null;
            Refresh();
            try {
                var opened = await Task.Run(() => Session.Open(path, cancel.Token));
                if (Data != null) Data.Dispose();
                Data = opened;
                U<RadioButton>("Select_" + Data.Number.Id).IsChecked = true;
                C("FastRam").IsChecked = Data.FastRam;
                ResetSizing();
                SetPrefix(null);
                C("Continuous").IsChecked = false;
                C("Verify").IsChecked = Data.Verify;
                FillSize(Data.Size, false);
                Box("Offset").Text = Data.Next.ToString(En);
                previous = previousEnd = 0;
                if (Data.Last != null) Preview(Data.Preview(), true); else PreviewReference();
                currentStage = Data.Next >= Data.EndLimit ? "Target reached" : "Session ready  ·  Next digit " + N(Data.Next + 1);
            } catch (OperationCanceledException) { currentStage = "Opening cancelled"; }
            catch (Exception ex) { currentStage = "Could not open session"; Error(ex); }
            finally { Loading = false; PickDevice(Device); FinishAction(); }
        }

        void FinishAction()
        {
            cancel.Dispose();
            cancel = null;
            Refresh();
            if (closing) Window.Close();
        }

        [StructLayout(LayoutKind.Sequential)]
        struct MemoryStatus
        {
            internal uint Length, Load;
            internal ulong Physical, Available, PageFile, FreePageFile, Virtual, FreeVirtual, Extended;
        }

        [DllImport("kernel32.dll")]
        static extern bool GlobalMemoryStatusEx(ref MemoryStatus status);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool GetDiskFreeSpaceEx(string folder, out long available, IntPtr total, IntPtr free);

        internal static long AvailableSpace(string folder)
        {
            // A mounted SSD can have a different capacity from the drive root.
            long available;
            if (!GetDiskFreeSpaceEx(folder, out available, IntPtr.Zero, IntPtr.Zero))
                throw new IOException("Could not check free space in " + folder, new Win32Exception(Marshal.GetLastWin32Error()));
            return available;
        }

        internal static long HybridBytes(long start, long size, bool verify)
        {
            return BatchSizing.Workspace(start + size, verify, true) + size + (start == 0 ? 3 : 1);
        }

        internal bool CheckHybridSpace(long start, long size, long free, bool automatic)
        {
            if (!Hybrid(start + size)) return true;
            long estimate = HybridBytes(start, size, C("Verify").IsChecked == true);
            if (free >= estimate) return true;
            string warning = "Hybrid mode needs an estimated " + Bytes(estimate) +
                " for SSD scratch and output. Only " + Bytes(free) + " is available. " +
                "A full drive can exhaust RAM or stop the calculation.";
            // The scratch estimate is approximate. Only an explicit manual
            // launch can override it, and the output must always fit.
            if (!automatic && !Adaptive && free >= size + (start == 0 ? 3 : 1)) {
                if (MessageBox.Show(Window, warning + "\n\nContinue anyway?", "PiForge disk estimate",
                    MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) == MessageBoxResult.Yes) return true;
            } else {
                C("Continuous").IsChecked = false;
                Error(new IOException("Calculation paused. " + warning + " Free up space or reduce the batch size."));
            }
            C("Continuous").IsChecked = false;
            return false;
        }

        bool ConfirmMemory(long end)
        {
            if (!Ram(end)) return true;
            long estimate = BatchSizing.Workspace(end, C("Verify").IsChecked == true);
            var status = new MemoryStatus { Length = (uint)Marshal.SizeOf(typeof(MemoryStatus)) };
            if (!GlobalMemoryStatusEx(ref status) || (ulong)estimate <= status.Available) return true;
            string help = Pi ? "Use smaller batches or start a new session with Fast RAM mode off." :
                "Choose a smaller end position or free up memory.";
            return MessageBox.Show(Window, "Estimated workspace at " + N(end) + " places is " + Bytes(estimate) +
                ". Available RAM is " + Bytes((long)status.Available) + ". The calculation may slow down or fail. " +
                help + "\n\nContinue anyway?", "PiForge memory estimate", MessageBoxButton.YesNo,
                MessageBoxImage.Warning, MessageBoxResult.No) == MessageBoxResult.Yes;
        }

        internal async Task Calculate()
        {
            if (Running || Loading || (Pi && Device == unavailable) || !B("Run").IsEnabled) return;
            cancel = new CancellationTokenSource();
            var token = cancel.Token;
            Running = true;
            try {
                bool firstLaunch = Data == null, automatic = false;
                if (firstLaunch) {
                    long size = Session.Parse(Box("Amount").Text, false), start = Session.Parse(Box("Offset").Text, true);
                    if (!ConfirmMemory(start + size)) { C("Continuous").IsChecked = false; return; }
                    if (Hybrid(start + size)) {
                        Directory.CreateDirectory(Root);
                        if (!CheckHybridSpace(start, size, AvailableSpace(Root), false)) return;
                    }
                    Data = Session.Create(Root, size, start, C("Verify").IsChecked == true, Number, C("FastRam").IsChecked == true);
                }
                do {
                    token.ThrowIfCancellationRequested();
                    // Pause at a boundary if the user is still typing. Never
                    // start a partially entered count on an automatic run.
                    long nextSize;
                    try { nextSize = Session.Parse(Box("Amount").Text, false); }
                    catch (FormatException) { nextSize = 0; }
                    if (sizePending || nextSize == 0 || Data.Next > Data.EndLimit - nextSize ||
                        (Adaptive && (nextSize > Plan.Limit(Data.Next) || sizingMessage != null))) {
                        C("Continuous").IsChecked = false;
                        break;
                    }
                    long free = AvailableSpace(Data.Folder);
                    if (!firstLaunch && !CheckHybridSpace(Data.Next, nextSize, free, automatic)) break;
                    if (Adaptive && nextSize > BatchSizing.Fits(Data.Next, free, Data.Verify, Data.FastRam, Data.HybridEnabled)) {
                        C("Continuous").IsChecked = false;
                        sizingMessage = "Paused. Check free space or lower the size.";
                        break;
                    }
                    if (!firstLaunch && !ConfirmMemory(Data.Next + nextSize)) {
                        C("Continuous").IsChecked = false;
                        break;
                    }
                    firstLaunch = false;
                    manualSize = suggested = false;
                    Data.SetSize(nextSize);
                    if (free < Data.Bytes)
                        throw new IOException("Insufficient free space for the next file. Saved batches are intact.");
                    var meter = new Meter(Data.Size, Data.Next, Data.Verify, previous, previousEnd,
                        (Data.InRam(Data.Next + Data.Size) || Data.UsesHybrid(Data.Next + Data.Size)), Data.Number == Constant.Pi) {
                        PriorNs = Data.TotalNs, BatchNumber = Data.Batches + 1
                    };
                    Meter = meter;
                    Box("Offset").Text = meter.End.ToString(En);
                    Refresh();
                    timer.Interval = TimeSpan.FromMilliseconds(33);
                    clock.Restart();
                    timer.Start();
                    Action<string> feed = line => {
                        double seconds = ((double)clock.ElapsedTicks / Stopwatch.Frequency);
                        Window.Dispatcher.BeginInvoke(new Action(() => {
                            if (Meter == meter && clock.IsRunning) meter.Feed(line, seconds);
                        }));
                    };
                    meter.ComputeNs = await Task.Run(() => Data.Run(Device, Prefix, feed, token, clock));
                    clock.Stop();
                    timer.Stop();
                    previous = Data.LastNs / 1e9;
                    previousEnd = Data.Next;
                    meter.Finish(previous);
                    automatic = true;
                    if (History.IsOpen) RefreshHistory();
                    Box("Offset").Text = Data.Next.ToString(En);
                    Preview(Data.Preview(), true);
                    if (Adaptive) Suggest(); else Render();
                    if (Data.Next >= Stop) C("Continuous").IsChecked = false;
                    if (C("Continuous").IsChecked != true || token.IsCancellationRequested) break;
                    // Yield to input and repaint even when batches finish instantly.
                    await Task.Delay(400);
                    while ((asking || Sizing.IsOpen) && !token.IsCancellationRequested &&
                        C("Continuous").IsChecked == true) await Task.Delay(100);
                } while (C("Continuous").IsChecked == true && !token.IsCancellationRequested);
            } catch (OperationCanceledException) {
                currentStage = "Stopped  ·  Saved batches retained";
                if (Meter != null) { Meter.Stage = currentStage; Meter.Remaining = -1; }
            } catch (Exception ex) {
                clock.Stop();
                timer.Stop();
                currentStage = "Calculation stopped";
                if (Meter != null) { Meter.Stage = currentStage; Meter.Remaining = -1; }
                C("Continuous").IsChecked = false;
                Error(ex);
            } finally {
                Running = false;
                sizePending = false;
                if (Data != null) Box("Offset").Text = Data.Next.ToString(En);
                clock.Stop();
                timer.Stop();
                FinishAction();
            }
        }

        internal static string DurationNs(long ns)
        {
            if (ns < 1000) return ns.ToString(En) + " ns";
            if (ns < 1000000) return (ns / 1000m).ToString("0.000", En) + " µs";
            if (ns < 1000000000) return ((ns / 1000) / 1000m).ToString("0.000", En) + " ms";
            return Clock(ns / 1e9);
        }

        // Give short compute stages three fractional microsecond digits.
        // Keep the live wall clock compact while the batch is in progress.
        internal static string ComputeTime(long ns)
        {
            if (ns >= 1000 && ns < 100000000)
                return (ns / 1000m).ToString("N3", En) + " µs";
            return DurationNs(ns);
        }

        internal static string Clock(double seconds, bool precise = true)
        {
            if (seconds < 0) return "—";
            if (precise && seconds > 0 && seconds < 1)
                return DurationNs((long)((decimal)seconds * 1000000000));
            if (precise && seconds < 60) {
                // Convert completed milliseconds only. FromSeconds on .NET
                // Framework rounds to the nearest ms and can show 60 too early.
                long ms = (long)((decimal)seconds * 1000);
                return TimeSpan.FromMilliseconds(ms).ToString(@"mm\:ss\.fff", En);
            }
            if (seconds > 86400 * 999) return "> 999 days";
            var time = TimeSpan.FromSeconds(Math.Floor(seconds));
            if (time.TotalDays >= 1) return time.Days + "d " + time.Hours + "h " + time.Minutes + "m";
            return time.ToString(time.TotalHours >= 1 ? @"h\:mm\:ss" : @"mm\:ss", En);
        }

        internal static string RateText(double rate)
        {
            if (rate < 0 || Double.IsNaN(rate) || Double.IsInfinity(rate)) return "—";
            if (rate > 0 && rate < .01) return "< 0.01";
            return rate >= 1e9 ? Short(rate) : rate.ToString(rate > 0 && rate < 100 ? "N2" : "N0", En);
        }

        internal System.Windows.Controls.Primitives.Popup History
        {
            get { return U<System.Windows.Controls.Primitives.Popup>("History"); }
        }

        internal sealed class HistoryRow
        {
            readonly Session.BatchTime item;
            internal HistoryRow(Session.BatchTime time) { item = time; }
            public string Index { get { return N(item.Number); } }
            public string Digits { get { return N(item.Digits); } }
            public string Time { get { return item.Ns == 0 ? "—" : Clock(item.Ns / 1e9); } }
            public string Exact { get { return item.Ns == 0 ? "No saved time" : N(item.Ns) + " ns"; } }
            public string Speed { get { return item.Ns == 0 ? "—" : RateText(item.Digits / (item.Ns / 1e9)); } }
        }

        void RefreshHistory()
        {
            var times = Data == null ? new Session.BatchTime[0] : Data.History();
            U<ListBox>("HistoryRows").ItemsSource = Array.ConvertAll(times, t => new HistoryRow(t));
            T("NoHistory").Visibility = times.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
            T("HistoryNote").Text = Data != null && Data.MissingTimes > 0 ?
                "Rows with no timing record show a dash and are excluded from total elapsed time." :
                "Saved batches only. Elapsed time includes verification and file output.";
        }

        long EstimatedStart()
        {
            if (Data != null) return Data.Next;
            try { return Session.Parse(Box("Offset").Text, true); }
            catch (FormatException) { return 0; }
        }

        void RenderClocks()
        {
            var m = Meter;
            T("Elapsed").Text = Clock(m == null ? 0 : m.Elapsed);
            // Freeze the baseline at launch so the worker publishing a file
            // before the UI continuation runs cannot count its time twice.
            bool live = Running && m != null && m.Fraction < 1;
            double total = live ? m.PriorNs / 1e9 + m.Elapsed : Data == null ? 0 : Data.TotalNs / 1e9;
            T("TotalElapsed").Text = total == 0 && Data != null && Data.MissingTimes > 0 ? "—" : Clock(total);
            double left = m == null ? -1 : m.Remaining;
            bool done = m != null && m.Fraction == 1 && m.ComputeNs > 0;
            T("Eta").Text = done ? ComputeTime(m.ComputeNs) : left < 0 && Running ?
                "Measuring…" : Clock(left >= 60 ? Math.Ceiling(left) : left);
        }

        internal void Render()
        {
            var m = Meter;
            bool complete = m != null && m.Fraction == 1;
            double fraction = m == null ? 0 : m.Fraction;
            long saved = Data == null ? 0 : Data.Saved;
            long batch = m != null && m.BatchNumber > 0 ? m.BatchNumber :
                Data == null ? 1 : Data.Batches + (complete ? 0 : 1);
            T("Batch").Text = "Batch " + N(batch);
            T("Stage").Text = m == null ? currentStage : m.Stage;
            U<System.Windows.Shapes.Ellipse>("Dot").Fill = Running || complete ? Mint : Muted;
            T("Count").Text = (fraction > 0 && !complete ? "≈ " : "") + N((long)(fraction * target));
            T("Goal").Text = " / " + N(target) + (fraction > 0 && !complete ? " digits (est.)" : " digits");
            T("Count").ToolTip = "Estimated work expressed as digits. Only Total saved counts checked output.";
            T("Percent").Text = (100 * fraction).ToString("0.#", En) + "%";
            U<Border>("FillBar").Width = U<Border>("TrackBar").ActualWidth * fraction;
            bool measured = complete && m.ComputeNs > 0;
            T("EtaTitle").Text = measured ? "Compute time" : "Time left (est.)";
            T("Eta").ToolTip = measured ? N(m.ComputeNs) + " ns across the calculation and verification stages" :
                "Estimated time left in this batch";
            T("Elapsed").ToolTip = complete ? N((long)((decimal)m.Elapsed * 1000000000)) +
                " ns for the full batch including startup and file checks" : "Elapsed time for this batch";
            long missing = Data == null ? 0 : Data.MissingTimes;
            T("TotalTitle").Text = missing > 0 ? "Total elapsed*" : "Total elapsed";
            T("TotalElapsed").ToolTip = missing > 0 ? "No saved timing for " + N(missing) + " batch(es). Open batch history for details." :
                "Time spent on saved batches plus the running batch. Excludes idle time and cancelled work.";
            bool hasRate = m != null && (Running || complete) && m.Rate >= 0;
            T("Speed").Text = hasRate ? (complete ? "" : "≈ ") + RateText(m.Rate) : "—";
            T("SpeedUnit").Text = complete ? "digits/s avg" : "digits/s";
            U<StackPanel>("SpeedPanel").ToolTip = complete ? "Verified digits divided by full batch elapsed time." :
                "Estimated digits per second over the last three seconds of batch progress.";
            RenderClocks();
            T("Converted").Text = N(m == null ? 0 : m.Converted);
            T("Saved").Text = N(saved);
            T("Saved").ToolTip = N(saved) + " decimal places saved in this session";
            if (m != null && (Running || Device != unavailable)) T("Backend").Text = Pi ? m.Backend : "CPU  ·  Parallel workers";
            T("Converted").ToolTip = T("Converted").Text + " positions formatted in this batch";
            long end = m == null ? target + EstimatedStart() : m.End;
            T("GPU").Text = m != null && m.Products > 0 ?
                N(m.Products) + " GPU products" + (m.Milliseconds > 0 ? "   ·   " + m.Milliseconds.ToString("N1", En) + " ms CUDA" : "") :
                (Ram(end) ? "Fast RAM" : Hybrid(end) ? "Hybrid RAM + SSD" : "Checkpoints on") +
                "   ·   " + Environment.ProcessorCount + " logical processors";
            Draw();
        }

        static string Short(double x)
        {
            double div = 1;
            string label = "";
            if (x >= 1e12) { div = 1e12; label = "T"; }
            else if (x >= 1e9) { div = 1e9; label = "B"; }
            else if (x >= 1e6) { div = 1e6; label = "M"; }
            else if (x >= 1e3) { div = 1e3; label = "K"; }
            return (x / div).ToString("0.##", En) + label;
        }

        static void Label(Canvas canvas, string text, double x, double y, double alignment)
        {
            var block = new TextBlock { Text = text, FontSize = 11.5, Foreground = Muted };
            block.Measure(new Size(Double.PositiveInfinity, Double.PositiveInfinity));
            Canvas.SetLeft(block, Math.Max(0, Math.Min(x - block.DesiredSize.Width * alignment, canvas.ActualWidth - block.DesiredSize.Width)));
            Canvas.SetTop(block, y);
            canvas.Children.Add(block);
        }

        internal static string AxisTime(double t, double span)
        {
            if (span >= 60) return Clock(t, false);
            // Use completed units as the stopwatch does. Rounding the graph
            // independently can put its endpoint a microsecond ahead.
            decimal scale = span < .000001 ? 1000000000m : span < .001 ? 1000000m : span < 1 ? 1000m : 1m;
            string unit = span < .000001 ? "ns" : span < .001 ? "µs" : span < 1 ? "ms" : "s";
            decimal resolution = span < .000001 ? 1m : 1000m;
            decimal value = Decimal.Truncate((decimal)t * scale * resolution) / resolution;
            return value.ToString("0.###", En) + unit;
        }

        void Draw()
        {
            var plot = U<Canvas>("Plot");
            double x = 51, top = 10, w = plot.ActualWidth - x - 11, h = plot.ActualHeight - top - 28;
            plot.Children.Clear();
            if (w < 100 || h < 10) return;
            bool empty = Meter == null || Meter.Points.Count < 2;
            T("Placeholder").Visibility = empty && h > 50 ? Visibility.Visible : Visibility.Collapsed;
            var edge = ColorOf("#2B3749");
            int rows = h >= 120 && target >= 4 ? 4 : h >= 50 && target >= 2 ? 2 : 1;
            for (int i = 0; i <= rows; i++) {
                double y = top + h * i / rows;
                var line = new System.Windows.Shapes.Line { X1 = x, X2 = x + w, Y1 = y, Y2 = y, Stroke = edge, StrokeThickness = 1 };
                if (i != rows) line.StrokeDashArray = new DoubleCollection { 4, 4 };
                plot.Children.Add(line);
                Label(plot, Short(Math.Round(target * (1.0 - (double)i / rows))), x - 10, y - 8, 1);
            }
            double span = empty ? 1 : Math.Max(1e-9, Meter.Elapsed);
            for (int i = 0; i <= 4; i++) {
                double left = x + w * i / 4;
                double t = span * i / 4;
                if (!empty || i == 0) {
                    Label(plot, AxisTime(t, span), left, top + h + 7, i == 4 ? 1 : .5);
                }
            }
            if (empty) return;
            var curve = new System.Windows.Shapes.Polyline {
                Stroke = Mint, StrokeThickness = 2.6, StrokeLineJoin = PenLineJoin.Round
            };
            var under = new System.Windows.Shapes.Polygon {
                Fill = new LinearGradientBrush(Color.FromArgb(85, 65, 218, 174), Color.FromArgb(3, 65, 218, 174), 90)
            };
            under.Points.Add(new Point(x, top + h));
            Point tip = new Point(x, top + h);
            foreach (var p in Meter.Points) {
                tip = new Point(x + w * Math.Min(1, p.X / span), top + h * (1 - p.Y));
                curve.Points.Add(tip);
                under.Points.Add(tip);
            }
            under.Points.Add(new Point(tip.X, top + h));
            plot.Children.Add(under);
            plot.Children.Add(curve);
            var endpoint = new System.Windows.Shapes.Ellipse {
                Width = 10, Height = 10, Fill = Mint, Stroke = ColorOf("#113D39"), StrokeThickness = 2
            };
            Canvas.SetLeft(endpoint, tip.X - 5);
            Canvas.SetTop(endpoint, tip.Y - 5);
            plot.Children.Add(endpoint);
        }
    }
}
