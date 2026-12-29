// Optional independent CPU tool. Compiles with Windows' .NET Framework C# 5 compiler.
using System;
using System.Diagnostics;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace PiForge.External {
    internal static class YC {
        public const string Tag = "v0.8.7.9547b";
        public const string Repo = "https://github.com/Mysticial/y-cruncher";
        public const string License = "https://www.numberworld.org/y-cruncher/license.html";
        public static readonly string Cache = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "PiForge", Tag);
        const string ArchiveHash = "3be696c1cc44907f2ea73aac35de4a5d45048255308f34ed4410a743163a4f87";
        public static string Find(string root) {
            if (!Directory.Exists(root)) return null;
            return Directory.GetFiles(root, "y-cruncher.exe", SearchOption.AllDirectories).FirstOrDefault();
        }
        static string Hash(string path) {
            using (var stream = File.OpenRead(path))
            using (var sha = SHA256.Create())
                return BitConverter.ToString(sha.ComputeHash(stream)).Replace("-","").ToLowerInvariant();
        }
        public static string Install() {
            string existing = Find(Cache);
            if (existing != null) return existing;
            string stage = Cache + "-" + Guid.NewGuid().ToString("N");
            string archive = stage + ".zip";
            Directory.CreateDirectory(Path.GetDirectoryName(Cache));
            try {
                ServicePointManager.SecurityProtocol = SecurityProtocolType.Tls12;
                using (var client = new WebClient()) {
                    client.Headers.Add("User-Agent","PiForge/4.1");
                    client.DownloadFile(Repo + "/releases/download/" + Tag + "/y-cruncher." + Tag + ".zip", archive);
                    if (Hash(archive) != ArchiveHash)
                        throw new IOException("Downloaded archive failed SHA-256 verification.");
                }
                ZipFile.ExtractToDirectory(archive, stage);
                if (Find(stage) == null) throw new IOException("Missing y-cruncher.exe in the release.");
                Directory.Move(stage, Cache);
                return Find(Cache);
            } finally {
                if (File.Exists(archive)) File.Delete(archive);
                if (Directory.Exists(stage)) Directory.Delete(stage,true);
            }
        }
        public static string Args(string size, bool output, string directory) {
            if (!new[]{"25m","100m","1b","5b","10b"}.Contains(size)) throw new ArgumentException("Invalid precision.");
            string cmd = "pause:-2 skip-warnings colors:0 PII:-1 status:none ";
            string dest = " -o \"" + directory.Replace('\\','/') + "/\"";
            if (output) return cmd + "custom pi -dec:" + size + " -hex:0" + dest + " -od:1 -compress:0 -verify:1 -mode:ram";
            return cmd + "bench " + size + dest + " -od:0";
        }
        public static double ReadTime(string text) {
            var m = Regex.Match(text, @"(?im)Total\s+Computation\s+Time\s*[:=]\s*([0-9]+(?:[.,][0-9]+)?)\s*(?:s\b|sec)");
            double time;
            if (m.Success && Double.TryParse(m.Groups[1].Value.Replace(',','.'),NumberStyles.AllowDecimalPoint,CultureInfo.InvariantCulture,out time) && time>0) return time;
            return 0;
        }
        // The built-in spot check is independent of both timing and file output.
        public static bool SpotChecked(string log, long digits) {
            var results = Regex.Matches(log, @"(?im)^[ \t]*Spot Check:[ \t]*(.*?)\r?$");
            if (results.Count != 1) return false;
            string expected = "Good through " + digits.ToString("N0",CultureInfo.InvariantCulture);
            return results[0].Groups[1].Value.Trim() == expected;
        }
        public static string Duration(double s) {
            return TimeSpan.FromSeconds(s).ToString(@"hh\:mm\:ss\.fff", CultureInfo.InvariantCulture);
        }
        public static string Projection(double s) {
            // Ratios from the 1B and 10B columns on the published laptop table.
            return Duration(s*13.7) + " to " + Duration(s*18.2);
        }
        public static double Run(string exe, string size, bool save, string dir, Action<string> update, Action<Process> started) {
            if (!File.Exists(exe)) throw new FileNotFoundException("Choose the official y-cruncher.exe first.");
            if (Directory.Exists(dir)) throw new IOException("Choose a fresh result folder.");
            Directory.CreateDirectory(dir);
            var info = new ProcessStartInfo(exe, Args(size,save,dir)) {
                UseShellExecute=false, CreateNoWindow=true, WorkingDirectory=dir,
                RedirectStandardOutput=true, RedirectStandardError=true, RedirectStandardInput=true
            };
            var text = new StringBuilder();
            using (var process = new Process { StartInfo=info }) {
                DataReceivedEventHandler receive = (sender, e) => {
                    if (String.IsNullOrWhiteSpace(e.Data)) return;
                    lock (text) text.AppendLine(e.Data);
                    update(e.Data);
                };
                process.OutputDataReceived += receive;
                process.ErrorDataReceived += receive;
                if (!process.Start()) throw new IOException("Could not start y-cruncher.");
                started(process);
                try {
                    process.StandardInput.Close();
                    process.BeginOutputReadLine();
                    process.BeginErrorReadLine();
                    process.WaitForExit();
                    File.WriteAllText(Path.Combine(dir,"PiForge-run.log"),text.ToString());
                    if (process.ExitCode != 0) throw new IOException("y-cruncher exited with code " + process.ExitCode + ". Review the log.");
                } finally { started(null); }
            }
            string log=text.ToString();
            double seconds=ReadTime(log);
            if (seconds<=0 || Regex.IsMatch(log,@"(?i)verification failed|computation failed|failed verification|computation aborted"))
                throw new IOException("No successful timed result confirmed. Review PiForge-run.log.");
            long digits = Int64.Parse(size.Substring(0,size.Length-1), CultureInfo.InvariantCulture)
                * (size.EndsWith("m") ? 1000000L : 1000000000L);
            if (!SpotChecked(log, digits))
                throw new IOException("No successful spot check for the requested digit count. Inspect PiForge-run.log.");
            if (save) {
                if (!log.Contains("Verifying Decimal Output:") || !log.Contains("Verifying Base Conversion:"))
                    throw new IOException("Output verification could not be confirmed. Check PiForge-run.log.");
                var files = new DirectoryInfo(dir).GetFiles("*",SearchOption.AllDirectories);
                var output = files.FirstOrDefault(f=>f.Length >= digits + 2 && f.Name != "PiForge-run.log");
                if (output==null) throw new IOException("Expected decimal file was not found. Inspect the run folder.");
                using (var f=output.OpenRead()) {
                    var prefix = new byte[128];
                    int n=f.Read(prefix,0,prefix.Length);
                    string value=Regex.Replace(Encoding.ASCII.GetString(prefix,0,n),@"\s","");
                    if (!value.StartsWith("3.1415926535897932384626433832795028841971",StringComparison.Ordinal))
                        throw new IOException("Unexpected decimal prefix. Inspect the run folder.");
                    // Read just the tail. y-cruncher has already verified the full file.
                    f.Seek(-prefix.Length,SeekOrigin.End);
                    n=f.Read(prefix,0,prefix.Length);
                    string tail=Regex.Replace(Encoding.ASCII.GetString(prefix,0,n),@"\s","");
                    var row=Regex.Match(log,@"(?m)^[ \t]*((?:[0-9]{10}[ \t]+){5}):[ \t]*" +
                        digits.ToString("N0",CultureInfo.InvariantCulture) + @"[ \t]*\r?$");
                    string last=Regex.Replace(row.Groups[1].Value,@"\s","");
                    if (!row.Success || last.Length!=50 || !tail.EndsWith(last,StringComparison.Ordinal))
                        throw new IOException("Last 50 digits differ from the calculation log. Inspect the run folder.");
                }
                update("Output checked against the first 40 decimal places and the final 50 digits in the log.");
            }
            return seconds;
        }
    }

    internal sealed class PanelForm : Form {
        readonly Color ink=Color.FromArgb(236,243,251), muted=Color.FromArgb(166,186,205),
            mint=Color.FromArgb(89,226,193), card=Color.FromArgb(23,33,48);
        readonly TextBox log=new TextBox(), engine=new TextBox(), folder=new TextBox();
        readonly ComboBox mode=new ComboBox();
        readonly Stopwatch clock=new Stopwatch();
        readonly Timer timer=new Timer();
        Label elapsed, result, summary;
        Button run, stop, get, browse, choose, open;
        volatile Process worker;
        bool active;
        string last;

        Label TextAt(string value,int x,int y,int w,int h,float pt,Color c,bool bold=false) {
            var label=new Label {Text=value, ForeColor=c, Font=new Font("Segoe UI",pt,bold?FontStyle.Bold:FontStyle.Regular),
                AutoEllipsis=true, UseMnemonic=false};
            label.SetBounds(x,y,w,h);
            Controls.Add(label);
            return label;
        }
        Button Btn(string label,int x,int y,int w,EventHandler handler) {
            var b=new Button {Text=label,ForeColor=ink,BackColor=card,FlatStyle=FlatStyle.Flat,Cursor=Cursors.Hand};
            b.FlatAppearance.BorderSize=0;
            b.SetBounds(x,y,w,34);
            b.Click+=handler;
            Controls.Add(b);
            return b;
        }
        void PathBox(TextBox box,int y,int width) {
            box.SetBounds(28,y,width,28);
            box.BackColor=card; box.ForeColor=ink; box.BorderStyle=BorderStyle.FixedSingle;
            box.ReadOnly=true;
            Controls.Add(box);
        }
        void Print(string line) {
            if (InvokeRequired) { BeginInvoke(new Action<string>(Print),line); return; }
            if (log.TextLength>90000) log.Clear();
            log.AppendText(line + Environment.NewLine);
        }
        void Busy(bool starting) {
            active=starting;
            get.Enabled=run.Enabled=browse.Enabled=choose.Enabled=mode.Enabled=!starting;
            stop.Enabled=starting && worker!=null;
        }
        PanelForm() {
            Text="PiForge    /    y-cruncher";
            AutoScaleMode=AutoScaleMode.Dpi;
            AutoScaleDimensions=new SizeF(96,96);
            ClientSize=new Size(740,622);
            BackColor=Color.FromArgb(14,21,32);
            ForeColor=ink;
            Font=new Font("Segoe UI",10);
            FormBorderStyle=FormBorderStyle.FixedSingle;
            MaximizeBox=false; StartPosition=FormStartPosition.CenterScreen;
            TextAt("π    PiForge   /   y-cruncher",24,18,470,38,18,ink,true);
            TextAt("CPU ONLY     •     10B GOAL     05:00",478,28,250,25,9,mint,true);
            TextAt("Official Windows engine",26,67,360,24,10,muted);
            PathBox(engine,97,444);
            browse=Btn("Browse",482,92,88,(s,e)=>{
                using (var dlg=new OpenFileDialog {Filter="y-cruncher.exe|y-cruncher.exe",Title="Select the extracted y-cruncher.exe"}) {
                    if (dlg.ShowDialog()==DialogResult.OK) engine.Text=dlg.FileName;
                }
            });
            get=Btn("Get official build",580,92,132,Install);
            TextAt("Run folder",26,135,440,23,10,muted);
            PathBox(folder,164,540);
            choose=Btn("Change folder",580,159,132,(s,e)=>{
                using (var dlg=new FolderBrowserDialog {Description="New runs use their own subfolders."})
                    if (dlg.ShowDialog()==DialogResult.OK) folder.Text=dlg.SelectedPath;
            });
            TextAt("Calculation",26,207,600,25,10,muted);
            mode.DropDownStyle=ComboBoxStyle.DropDownList;
            mode.BackColor=card; mode.ForeColor=ink; mode.FlatStyle=FlatStyle.Flat;
            mode.Items.AddRange(new string[]{"1B   •   Calibrate and estimate 10B","10B   •   Benchmark without saving digits",
                "10B   •   Save and verify decimal digits","5B   •   Sustained speed check","100M   •   Quick benchmark"});
            mode.SelectedIndex=0; mode.SetBounds(28,236,416,31); Controls.Add(mode);
            run=Btn("Start",456,231,132,RunSelected); run.BackColor=mint; run.ForeColor=BackColor;
            stop=Btn("Stop",598,231,114,Abort); stop.Enabled=false;
            TextAt("ELAPSED",26,290,144,21,9,muted,true);
            elapsed=TextAt("00:00:00.000",24,312,190,34,16,ink,true);
            TextAt("COMPUTE TIME",242,290,174,21,9,muted,true);
            result=TextAt("—",240,312,188,34,16,ink,true);
            open=Btn("Open latest run",546,301,166,(s,e)=>{
                if (!String.IsNullOrEmpty(last) && Directory.Exists(last)) Process.Start("explorer.exe","\""+last+"\"");
            });
            open.Enabled=false;
            summary=TextAt("Run 1B first for an estimate on this computer.",26,354,694,34,11,mint,true);
            PathBox(log,390,684); log.Multiline=true; log.Height=165;
            log.ScrollBars=ScrollBars.Vertical; log.Font=new Font("Consolas",9); log.MaxLength=200000;
            TextAt("y-cruncher by Alexander J. Yee    •    Results stay separate from PiForge sessions.",26,573,688,33,9,muted);
            folder.Text=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.MyDocuments),"PiForge","y-cruncher");
            string local=YC.Find(Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"y-cruncher"));
            engine.Text=local ?? YC.Find(YC.Cache) ?? "";
            ActiveControl=mode;
            Print(String.IsNullOrEmpty(engine.Text) ? "Choose an existing official executable or get " + YC.Tag + " from GitHub." :
                "Engine selected. Choose a calculation and press Start.");
            Print("Auto CPU selection and default parallelism. No GPU work during these runs.");
            Print("For 10B, close memory-heavy programs. Saved digits need about 10 GB of free disk.");
            timer.Interval=100;
            timer.Tick+=(s,e)=>{elapsed.Text=YC.Duration(clock.Elapsed.TotalSeconds); stop.Enabled=worker!=null;};
            FormClosing+=(s,e)=>{ if (active) {e.Cancel=true; MessageBox.Show("Stop the running calculation or wait for setup to finish.");} };
        }

        async void Install(object s,EventArgs e) {
            if (MessageBox.Show(this,"Get the official Windows release " + YC.Tag + " from GitHub?\n\n"
                +"y-cruncher is free for non-commercial and academic use. Review its license before downloading.\n"
                +YC.License+"\n\nThe download will be checked against the release SHA-256 and extracted to your local app data.",
                "y-cruncher license", MessageBoxButtons.YesNo,MessageBoxIcon.Information,MessageBoxDefaultButton.Button2)!=DialogResult.Yes) return;
            Busy(true);
            Print("Getting " + YC.Repo + "/releases/tag/" + YC.Tag);
            try {
                engine.Text=await Task.Run(()=>YC.Install());
                Print("Official build ready.");
            } catch (Exception ex) {
                Print(ex.Message); Print("Download the Windows archive from " + YC.Repo + "/releases then extract it and choose Browse.");
            } finally {Busy(false);}
        }

        void Abort(object sender,EventArgs e) {
            Process p=worker;
            if (p==null || MessageBox.Show(this,"Stop this calculation? Partial files will remain in its run folder.",
                "Stop",MessageBoxButtons.YesNo)!=DialogResult.Yes) return;
            try {
                if (!p.HasExited) Process.Start(new ProcessStartInfo(Path.Combine(Environment.SystemDirectory,"taskkill.exe"),
                    "/T /F /PID " + p.Id) {UseShellExecute=false,CreateNoWindow=true});
            } catch(Exception ex) {Print(ex.Message);}
        }

        async void RunSelected(object s,EventArgs e) {
            if (!File.Exists(engine.Text)) {Print("Choose y-cruncher.exe with Browse or use Get official build.");return;}
            int index=mode.SelectedIndex;
            string size=new[]{"1b","10b","10b","5b","100m"}[index];
            bool save=index==2;
            string exe=engine.Text;
            Busy(true); log.Clear(); result.Text="—";
            summary.Text="Running " + size.ToUpperInvariant() + " on the CPU…";
            try {
                string root=folder.Text;
                if (save && new DriveInfo(Path.GetPathRoot(root)).AvailableFreeSpace < 10500000000L)
                    throw new IOException("Choose a folder with at least 10.5 GB of free disk space.");
                last=Path.Combine(root,DateTime.Now.ToString("yyyyMMdd-HHmmss")+"-"+size+"-"+Guid.NewGuid().ToString("N").Substring(0,6));
                open.Enabled=true;
                Print("Output   " + last);
                clock.Restart(); timer.Start();
                double sec=await Task.Run(()=>YC.Run(exe,size,save,last,Print,p=>worker=p));
                result.Text=YC.Duration(sec);
                if (index==0) summary.Text="10B compute estimate    " + YC.Projection(sec);
                else if (index==3) summary.Text="10B compute estimate    " + YC.Duration(sec*2.15) + " to " + YC.Duration(sec*2.55);
                else if (size=="10b") summary.Text=(sec<=300?"Five-minute compute goal reached.":"Compute time exceeded five minutes.") + (save?"   Check the saved output log.":"   No digit file requested.");
                else summary.Text="Quick check finished. Try 1B to estimate sustained speed.";
                Print(summary.Text);
            } catch(Exception ex) {summary.Text="Run incomplete. See details below."; Print(ex.Message);}
            finally {timer.Stop();clock.Stop();elapsed.Text=YC.Duration(clock.Elapsed.TotalSeconds);Busy(false);}
        }
        [STAThread] static int Main(string[] args) {
            if (args.Length==1 && args[0]=="--test") {
                return YC.ReadTime("Total Computation Time:     91.125 seconds")==91.125 &&
                    YC.SpotChecked("Spot Check: Good through 10,000,000,000\r\n",10000000000L) &&
                    !YC.SpotChecked("Spot Check: Good through 1,000,000,000",10000000000L) &&
                    !YC.SpotChecked("Spot Check: Failed",10000000000L) &&
                    !YC.SpotChecked("",10000000000L) &&
                    YC.Args("10b",true,"d:\\test path").Contains("-verify:1") &&
                    YC.Args("1b",false,"d:\\a").EndsWith("-od:0") ? 0:1;
            }
            if (args.Length==3 && args[0]=="--smoke") {
                try {
                    string exe = args[1] == "install" ? YC.Install() : args[1];
                    if (args[1] == "install" && exe != YC.Install()) throw new IOException("Cached installation changed.");
                    Application.EnableVisualStyles();
                    Application.SetCompatibleTextRenderingDefault(false);
                    using (var panel = new PanelForm())
                    using (var view = new Bitmap(panel.Width, panel.Height)) {
                        panel.Show();
                        panel.DrawToBitmap(view, panel.ClientRectangle);
                        view.Save(args[2]+"-view.png", System.Drawing.Imaging.ImageFormat.Png);
                    }
                    YC.Run(exe,"25m",false,args[2]+"-bench",Console.WriteLine,p=>{});
                    YC.Run(exe,"25m",true,args[2]+"-save",Console.WriteLine,p=>{});
                    return 0;
                } catch(Exception ex) { File.WriteAllText(args[2]+"-error.txt",ex.ToString());return 1; }
            }
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            Application.Run(new PanelForm()); return 0;
        }
    }
}
