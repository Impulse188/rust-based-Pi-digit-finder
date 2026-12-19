using System;
using System.Diagnostics;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;

namespace PiForge
{
    // One immutable manifest, one engine workspace and one numbered file per
    // successful batch. Only a complete file with a matching receipt counts.
    internal sealed class Session : IDisposable
    {
        internal const long Max = 10000000000000L;
        internal const string Manifest = "session.piforge";
        internal readonly string Folder;
        internal readonly long Start;
        internal long Size { get; private set; }
        long lastSize;
        internal long LastSize { get { return lastSize; } }
        internal readonly bool Verify;
        internal long Batches { get; private set; }
        internal long Saved { get; private set; }
        internal long Next { get { return Start + Saved; } }
        internal string Last { get; private set; }
        readonly FileStream lease;
        internal long TotalNs { get; private set; }
        internal long LastNs { get; private set; }
        internal long MissingTimes { get; private set; }
        readonly List<BatchTime> times = new List<BatchTime>();

        internal struct BatchTime
        {
            internal long Number, Digits, Ns;
        }

        internal BatchTime[] History()
        {
            BatchTime[] rows;
            lock (times) rows = times.ToArray();
            Array.Reverse(rows);
            return rows;
        }

        internal static long Parse(string input, bool allowZero)
        {
            var match = Regex.Match(input.Trim(), @"^([0-9]+(?:_[0-9]+)*)(?:\.([0-9]+))?([kKmMbBtT]?)$");
            if (!match.Success) throw new FormatException("Use a whole number of digits, such as 100000, 10M, 1B or 3.14T.");
            string suffix = match.Groups[3].Value.ToUpperInvariant();
            int zeros = suffix.Length == 0 ? 0 : 3 * ("KMBT".IndexOf(suffix, StringComparison.Ordinal) + 1);
            string fraction = match.Groups[2].Value.TrimEnd('0');
            if (fraction.Length > zeros) throw new FormatException("The count must be a whole number of digits.");
            string digits = match.Groups[1].Value.Replace("_", "") + fraction.PadRight(zeros, '0');
            long value;
            if (!Int64.TryParse(digits, NumberStyles.None, CultureInfo.InvariantCulture, out value)
                || value > Max || (!allowZero && value == 0))
                throw new FormatException("Enter a positive batch size. The last decimal place cannot exceed 10 trillion.");
            return value;
        }

        internal static long PrefixCount(string path)
        {
            using (var f = File.OpenRead(path)) {
                long len = f.Length;
                if (len < 3 || f.ReadByte() != '3' || f.ReadByte() != '.')
                    throw new InvalidDataException("Choose a π file starting with 3. and decimal digits.");
                f.Position = len - 1;
                if (f.ReadByte() == 10) {
                    --len;
                    f.Position = len - 1;
                    if (f.ReadByte() == 13) --len;
                }
                if (len <= 2 || len - 2 > Max) throw new InvalidDataException("Unsupported prefix length.");
                return len - 2;
            }
        }

        static string Digest(byte[] bytes) { return BitConverter.ToString(bytes).Replace("-", ""); }
        static string Hash(string path, CancellationToken token)
        {
            using (var sha = SHA256.Create())
            using (var f = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read, 65536, FileOptions.SequentialScan)) {
                var buffer = new byte[1024 * 1024];
                int n;
                while ((n = f.Read(buffer, 0, buffer.Length)) != 0) {
                    token.ThrowIfCancellationRequested();
                    sha.TransformBlock(buffer, 0, n, null, 0);
                }
                sha.TransformFinalBlock(buffer, 0, 0);
                return Digest(sha.Hash);
            }
        }

        static string Header(long size, long start, bool verify)
        {
            string text = "PiForge 3\n" + size + "\n" + start + "\n" + (verify ? "1" : "0") + "\n";
            using (var h = SHA256.Create()) return text + Digest(h.ComputeHash(Encoding.ASCII.GetBytes(text))) + "\n";
        }

        Session(string folder, long size, long start, bool verify)
        {
            if (size < 1 || start < 0 || start > Max - size) throw new InvalidDataException("The requested range exceeds 10 trillion digits.");
            Size = size;
            Start = start;
            Verify = verify;
            Folder = folder;
            lease = File.Open(Path.Combine(folder, "session.lock"), FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None);
        }

        internal static Session Create(string root, long size, long start, bool verify)
        {
            string dir = Path.Combine(root, DateTime.Now.ToString("yyyy-MM-dd HH-mm-ss") + " " + Guid.NewGuid().ToString("N").Substring(0, 6));
            Directory.CreateDirectory(dir);
            var s = new Session(dir, size, start, verify);
            try {
                using (var f = new FileStream(Path.Combine(dir, Manifest), FileMode.CreateNew))
                using (var w = new StreamWriter(f, Encoding.ASCII)) w.Write(Header(size, start, verify));
                Directory.CreateDirectory(Path.Combine(dir, "checks"));
                return s;
            } catch { s.Dispose(); throw; }
        }

        internal static Session Open(string path, CancellationToken token)
        {
            if (!String.Equals(Path.GetFileName(path), Manifest, StringComparison.OrdinalIgnoreCase) || new FileInfo(path).Length > 512)
                throw new InvalidDataException("Select a session.piforge file.");
            string raw = File.ReadAllText(path);
            var parts = raw.Split('\n');
            if (parts.Length != 6) throw new InvalidDataException("Invalid session file.");
            long size = Parse(parts[1], false);
            long start = Parse(parts[2], true);
            bool verify = parts[3] == "1";
            if (Header(size, start, verify) != raw) throw new InvalidDataException("The session file checksum failed.");
            var s = new Session(Path.GetDirectoryName(path), size, start, verify);
            try {
                // v3 files already encode their inclusive positions. The
                // immutable header supplies a default for empty sessions.
                // Never multiply a batch count by the most recent size.
                string[] files = Directory.GetFiles(s.Folder, "pi-*.txt");
                Array.Sort(files, StringComparer.Ordinal);
                foreach (string file in files) {
                    token.ThrowIfCancellationRequested();
                    var range = Regex.Match(Path.GetFileName(file), @"\Api-([0-9]{14})-([0-9]{14})\.txt\z");
                    if (!range.Success) throw new InvalidDataException("Unexpected batch filename.\n" + file);
                    long first = Int64.Parse(range.Groups[1].Value, CultureInfo.InvariantCulture);
                    long last = Int64.Parse(range.Groups[2].Value, CultureInfo.InvariantCulture);
                    if (first != s.Next + 1 || last < first || last > Max)
                        throw new InvalidDataException("Saved batches have a gap, overlap or invalid range.\n" + file);
                    s.SetSize(last - s.Next);
                    string receipt = s.Receipt(s.Next);
                    if (new FileInfo(file).Length != s.Bytes || !File.Exists(receipt) || new FileInfo(receipt).Length != 64)
                        throw new InvalidDataException("A saved batch failed the integrity check.\n" + file);
                    string digest = File.ReadAllText(receipt);
                    if (Hash(file, token) != digest)
                        throw new InvalidDataException("A saved batch failed the integrity check.\n" + file);
                    s.Accept(file, s.ReadTime(file, digest));
                }
                return s;
            } catch { s.Dispose(); throw; }
        }

        // Called only between runs. Live edits stay on the UI thread until
        // the current worker has returned and published its file.
        internal void SetSize(long count)
        {
            if (count < 1 || count > Max - Next)
                throw new InvalidOperationException("The next batch exceeds the remaining digit range.");
            Size = count;
        }

        // Optional timing metadata lives beside the independent digest so that
        // a legacy session or a damaged time cannot invalidate checked digits.
        internal string TimePath(string file)
        {
            return Path.Combine(Folder, "checks", Path.GetFileName(file) + ".time");
        }

        static string TimeRecord(string file, string digest, long ns)
        {
            string text = ns.ToString(CultureInfo.InvariantCulture) + "\n" + Path.GetFileName(file) + "\n" + digest + "\n";
            using (var sha = SHA256.Create())
                return text + Digest(sha.ComputeHash(Encoding.ASCII.GetBytes(text))) + "\n";
        }

        long ReadTime(string file, string digest)
        {
            try {
                string path = TimePath(file);
                if (!File.Exists(path) || new FileInfo(path).Length > 256) return 0;
                string data = File.ReadAllText(path);
                long ns;
                if (!Int64.TryParse(data.Split('\n')[0], NumberStyles.None, CultureInfo.InvariantCulture, out ns)
                    || ns <= 0 || ns > Int64.MaxValue - TotalNs) return 0;
                return data == TimeRecord(file, digest, ns) ? ns : 0;
            } catch (IOException) { return 0; }
              catch (UnauthorizedAccessException) { return 0; }
        }

        void Accept(string file, long ns)
        {
            Last = file;
            lastSize = Size;
            Saved += Size;
            ++Batches;
            if (ns <= 0 || ns > Int64.MaxValue - TotalNs) {
                ns = 0;
                ++MissingTimes;
            }
            LastNs = ns;
            TotalNs += ns;
            lock (times) times.Add(new BatchTime { Number = Batches, Digits = Size, Ns = ns });
        }

        internal long Bytes { get { return Size + (Next == 0 ? 3 : 1); } }
        internal string FileAt(long after) { return FileAt(after, Size); }
        internal string FileAt(long after, long count)
        {
            return Path.Combine(Folder, "pi-" + (after + 1).ToString("D14", CultureInfo.InvariantCulture)
                + "-" + (after + count).ToString("D14", CultureInfo.InvariantCulture) + ".txt");
        }

        string Receipt(long after)
        {
            return Path.Combine(Folder, "checks", Path.GetFileName(FileAt(after)) + ".sha256");
        }

        internal string Preview()
        {
            if (Last == null) return "";
            using (var f = File.OpenRead(Last)) {
                byte[] b = new byte[(int)Math.Min(100, lastSize)];
                f.Seek(-b.Length - 1, SeekOrigin.End);
                using (var reader = new BinaryReader(f)) return Encoding.ASCII.GetString(reader.ReadBytes(b.Length));
            }
        }

        internal static string Engine { get { return Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "piforge.exe"); } }
        internal long Run(DeviceChoice device, string prefix, Action<string> report, CancellationToken token, Stopwatch clock = null)
        {
            token.ThrowIfCancellationRequested();
            if (clock == null) clock = Stopwatch.StartNew();
            if (Next > Max - Size) throw new InvalidOperationException("This batch would exceed the 10 trillion digit limit.");
            if (!File.Exists(Engine)) throw new FileNotFoundException("Extract the entire ZIP. Keep piforge.exe beside PiForge Desktop.exe.");
            string final = FileAt(Next);
            if (File.Exists(final)) throw new IOException("An output file already exists. No files were changed.");
            string file = "working-" + Guid.NewGuid().ToString("N") + ".part";
            string pending = Path.Combine(Folder, file);
            string args = Size + " --start " + Next + " --work-dir . -o " + file;
            if (Verify) args += " --verify";
            if (prefix != null && Batches == 0) args += " --prefix \"" + prefix + "\"";
            var info = new ProcessStartInfo(Engine, args) {
                WorkingDirectory = Folder, UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardError = true, StandardErrorEncoding = Encoding.UTF8
            };
            device.Configure(info);
            info.EnvironmentVariables["PIFORGE_DESKTOP"] = "1";
            long computeNs = 0;
            bool published = false;
            string last = "";
            try {
                using (var p = new Process { StartInfo = info }) {
                    p.Start();
                    using (token.Register(() => {
                        try { if (!p.HasExited) p.Kill(); } catch (InvalidOperationException) {} catch (System.ComponentModel.Win32Exception) {}
                    })) {
                        string line;
                        while ((line = p.StandardError.ReadLine()) != null) {
                            last = line;
                            if (line.StartsWith("@PF1\ttiming\tend\t", StringComparison.Ordinal)) {
                                var fields = line.Split('\t');
                                long ns;
                                if (fields.Length != 7 || !Int64.TryParse(fields[3], out ns) || ns < 0)
                                    throw new InvalidDataException("Invalid compute time from the engine.");
                                computeNs = checked(computeNs + ns);
                                continue;
                            }
                            if (line.StartsWith("@PF1\tpublished\tend\t" + Size + "\t" + Size + "\t", StringComparison.Ordinal)) published = true;
                            report(line);
                        }
                        p.WaitForExit();
                    }
                    token.ThrowIfCancellationRequested();
                    if (p.ExitCode != 0 || !published)
                        throw new InvalidOperationException(last.StartsWith("PiForge error:") ? last :
                            "The calculation did not finish. Make sure both programs came from the same ZIP.\n" + last);
                }
                if (new FileInfo(pending).Length != Bytes) throw new InvalidDataException("The checked output has an unexpected length.");
                string digest = Hash(pending, token);
                token.ThrowIfCancellationRequested();
                // A crash before the final rename can leave a receipt but cannot
                // advance the session. Recompute the missing batch on restart.
                File.WriteAllText(Receipt(Next), digest, Encoding.ASCII);
                File.Move(pending, final);
                // Stop measuring at publication. Ignore idle gaps, the time
                // spent browsing history and the delay before auto-continue.
                long nsElapsed = (long)(clock.ElapsedTicks * 1000000000m / Stopwatch.Frequency);
                try {
                    File.WriteAllText(TimePath(final), TimeRecord(final, digest, nsElapsed), Encoding.ASCII);
                } catch (IOException) { report("Timing history could not be saved."); }
                  catch (UnauthorizedAccessException) { report("Timing history could not be saved."); }
                Accept(final, nsElapsed);
                return computeNs;
            } finally {
                try { if (File.Exists(pending)) File.Delete(pending); } catch (IOException) {} catch (UnauthorizedAccessException) {}
            }
        }
        public void Dispose() { lease.Dispose(); }
    }
}
