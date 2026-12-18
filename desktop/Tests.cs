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

        static async Task Exercise(Desktop d, string root, string known, string previews)
        {
            Directory.CreateDirectory(previews);
            d.Window.Width = 1136;
            d.Window.Height = 808;
            d.Root = Path.Combine(root, "PiForge");
            d.Refresh();
            Check(d.T("Elapsed").Text == "00:00.000" && d.T("Eta").Text == "—", "Idle clocks");
            Check(Desktop.Clock(.001) == "00:00.001" && Desktop.Clock(1.001) == "00:01.001"
                && Desktop.Clock(12.345) == "00:12.345", "Preserve milliseconds including leading zeros");
            Check(Desktop.Clock(59.9999999) == "00:59.999" && Desktop.Clock(60) == "01:00"
                && Desktop.Clock(61.75) == "01:01" && Desktop.Clock(3600) == "1:00:00", "Minute and hour transitions");
            d.Running = true;
            d.Meter = new Meter(100, 100, false, .25, 100);
            d.Render();
            Check(d.T("Eta").Text == "Measuring…", "Unknown ETA before measurements");
            d.Meter.Feed("@PF1\tseries\tbegin\t0\t100\t0\t0", 0);
            Check(!d.Meter.Tick(.037) && d.Meter.Points.Count == 1, "Fast clock ticks avoid graph rebuilds");
            d.Render();
            Check(d.T("Elapsed").Text == "00:00.037" && d.Meter.Remaining > 0 && d.Meter.Remaining < 1
                && d.T("Eta").Text == Desktop.Clock(d.Meter.Remaining), "Subsecond elapsed and ETA");
            d.Meter.Finish(.1234);
            d.Render();
            Check(d.T("Elapsed").Text == "00:00.123" && d.T("Eta").Text == "00:00.000", "Finished subsecond time");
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
            Check(!d.B("Run").IsEnabled, "Block a replacement model at the same ID");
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
            Snapshot(d, Path.Combine(previews,"running.png"));
            d.Window.Width=960; d.Window.Height=655;
            Snapshot(d, Path.Combine(previews,"compact.png"));
            Console.WriteLine("Compact graph height " + d.U<System.Windows.Controls.Canvas>("Plot").ActualHeight);
            Check(d.U<System.Windows.Controls.Canvas>("Plot").ActualHeight >= 110, "Compact graph fits");
            Check(d.U<System.Windows.Controls.ScrollViewer>("OptionsScroll").ScrollableHeight == 0, "Compact options fit");
            
            d.Window.Width=1136; d.Window.Height=808;
            d.Running = false;
            d.Meter = null;
            d.Box("Amount").Text = "31";
            d.Box("Offset").Text = "0";
            d.Picker.SelectedItem = DeviceChoice.Cpu;
            d.C("Verify").IsChecked = true;
            var watch = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(30) };
            watch.Tick += delegate {
                if (d.Data != null && d.Data.Batches >= 2) d.C("Continuous").IsChecked = false;
            };
            watch.Start();
            await d.Calculate();
            watch.Stop();
            Check(d.Data.Batches == 2 && d.Data.Saved == 62 && d.Meter.Fraction == 1, "Continuous run stops at batch boundary");
            Check(d.T("Elapsed").Text == Desktop.Clock(d.Meter.Elapsed) && d.T("Eta").Text == "00:00.000",
                "Completed batch preserves measured duration");
            string folder = d.Data.Folder;
            Check(File.ReadAllText(d.Data.FileAt(0)) == known.Substring(0,33)+"\n", "First verified file includes 3.");
            Check(File.ReadAllText(d.Data.Last) == known.Substring(33,31)+"\n", "Next segment starts at place 32 with a zero");
            Check(File.Exists(Path.Combine(folder,".piforge-v2","Chudnovsky.pfc")), "Reusable checkpoint exists");
            Snapshot(d, Path.Combine(previews,"finished.png"));
            d.Data.Dispose();
            d.Data = null;
            await d.Load(Path.Combine(folder,Session.Manifest));
            Check(d.Data.Next == 62 && !d.C("Continuous").IsChecked.Value, "Reopen session without auto-start");
            await d.Calculate();
            Check(File.ReadAllText(d.Data.Last) == known.Substring(64,31)+"\n", "Next batch after restart");
            string first = d.Data.FileAt(0);
            string last = d.Data.Last;
            d.Data.Dispose();
            d.Data = null;
            byte[] damaged = File.ReadAllBytes(last);
            damaged[0] = (byte)'x';
            File.WriteAllBytes(last, damaged);
            bool caught = false;
            try { using (Session.Open(Path.Combine(folder,Session.Manifest), CancellationToken.None)) {} }
            catch (InvalidDataException) { caught = true; }
            Check(caught, "Changed output blocks resume");
            using (var other = Session.Create(root,100,31,true)) {
                bool signal = false;
                other.Run(DeviceChoice.Cpu, first, line => {
                    if (line.StartsWith("@PF1\tdecimal\tend\t100\t100\t")) signal = true;
                }, CancellationToken.None);
                Check(signal && File.ReadAllText(other.Last) == known.Substring(33,100)+"\n", "Prefix input and measured decimal count");
                bool aborted = false;
                try { other.Run(DeviceChoice.Cpu, null, line => {}, new CancellationToken(true)); }
                catch (OperationCanceledException) { aborted = true; }
                Check(aborted && other.Batches == 1, "Cancelled run leaves saved total unchanged");
                File.WriteAllText(other.FileAt(other.Next), "existing");
                try { other.Run(DeviceChoice.Cpu, null, line => {}, CancellationToken.None); } catch (IOException) {}
                Check(other.Batches == 1 && File.ReadAllText(other.FileAt(other.Next))=="existing", "No overwrite or false progress");
            }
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
