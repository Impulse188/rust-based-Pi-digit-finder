using System;
using System.Collections.Generic;
using System.Globalization;
using System.Windows;

namespace PiForge
{
    // A forecast of work, never a count of verified output. The fraction of
    // series work is measured. Opaque operations use bounded interpolation
    // until the engine reports an actual stage boundary.
    internal sealed class Meter
    {
        internal readonly List<Point> Points = new List<Point>();
        internal readonly long Size, End;
        internal long ComputeNs, PriorNs, BatchNumber;
        internal double Rate = -1;
        readonly Queue<Point> recent = new Queue<Point>();
        internal long Converted, Products;
        internal long Workers, PeakScratch, DeviceNs;
        internal string Cpu = "";
        internal readonly List<string> StageTimes = new List<string>();
        internal string SeriesProgress {
            get { return code == "series" ? "Series work  " + (100 * part).ToString("0.0", CultureInfo.InvariantCulture) + "%" : Stage; }
        }
        internal double Milliseconds, Elapsed, Fraction, Remaining = -1;
        internal string Stage = "Starting the engine", Backend = "Choosing a compute device";
        readonly bool verify;
        readonly double previous, seriesEnd;
        bool second;
        string code = "";
        double lo, hi, since, part, forecast, baseline;
        bool active;

        internal Meter(long size, long start, bool check, double prior, long priorEnd, bool inRam = false, bool hasRoot = true)
        {
            Size = size;
            End = start + size;
            verify = check;
            // Reading a saved prefix reduces the series share, while final
            // arithmetic still scales with the entire end position.
            seriesEnd = !hasRoot ? .55 : inRam ? .33 : .13 + .20 * ((double)size / End);
            previous = priorEnd > 0 ? prior * Math.Pow((double)(start + size) / priorEnd, 1.12) : 0;
            forecast = previous;
            Points.Add(new Point(0, 0));
            recent.Enqueue(new Point(0, 0));
        }

        void Phase(string key, double from, double to, string text, double now)
        {
            Stage = second ? "Second formula  ·  " + text : text;
            code = key;
            double first = verify ? .37 : .985;
            double weight = second ? (.985 - first) : first;
            double offset = second ? first : 0;
            lo = offset + from * weight;
            hi = offset + to * weight;
            if (key == "write") { lo = .985; hi = .997; }
            since = now;
            active = true;
            part = 0;
            if (key == "series" && !second) baseline = now;
            Fraction = Math.Max(Fraction, lo);
        }

        internal void Feed(string line, double now)
        {
            if (!line.StartsWith("@PF1\t", StringComparison.Ordinal)) {
                int start = line.IndexOf("CUDA / ", StringComparison.Ordinal);
                if (start < 0) start = line.IndexOf("OpenCL / ", StringComparison.Ordinal);
                if (start >= 0) {
                    int end = line.IndexOf("  |", start, StringComparison.Ordinal);
                    Backend = line.Substring(start, (end < 0 ? line.Length : end) - start);
                    if (line.Contains("Using CPU.")) Backend = "CPU  ·  Faster in calibration";
                } else if (line.Contains("CPU selected.") || line.Contains("CPU selected for") ||
                           line.Contains("CPU selected by") || line.Contains("GPU disabled.")) {
                    Backend = line.Contains("GPU unavailable") ? "CPU  ·  GPU unavailable" : "CPU";
                }
                return;
            }
            var f = line.Split('\t');
            if (f.Length != 7) return;
            long done, total, gpu, ns;
            if (!Int64.TryParse(f[3], out done) || !Int64.TryParse(f[4], out total)
                || !Int64.TryParse(f[5], out gpu) || !Int64.TryParse(f[6], out ns)) return;
            Products = gpu;
            Milliseconds = ns / 1e6;
            string key = f[1];
            if (key == "timing" && f[2] == "end") {
                StageTimes.Add(Stage + "  " + (done / 1e9).ToString("0.000000", CultureInfo.InvariantCulture) + " s");
                return;
            }
            if (key == "arithmetic") {
                Workers = done;
                Cpu = total == 1 ? "GMP x64" : "Portable Rust";
                return;
            }
            if (key == "resources") {
                PeakScratch = Math.Max(PeakScratch, done);
                DeviceNs = Math.Max(DeviceNs, total);
                return;
            }
            if (key == "second") { second = true; return; }
            if (key == "computed") { Converted = Size; return; }
            if (key == "published") { Stage = "Saving batch checksum"; return; }
            if (f[2] == "begin") {
                switch (key) {
                    case "device": Phase(key, 0, .006, "Testing GPU acceleration", now); break;
                    case "load": Phase(key, .006, .022, "Checking saved state", now); break;
                    case "series": Phase(key, .022, seriesEnd, "Computing the series", now); break;
                    case "merge": Phase(key, seriesEnd, seriesEnd+.052, "Extending the saved series", now); break;
                    case "audit": Phase(key, seriesEnd+.052, seriesEnd+.065, "Checking the series", now); break;
                    case "checkpoint": Phase(key, seriesEnd+.065, seriesEnd+.08, "Saving a checkpoint", now); break;
                    case "root": Phase(key, seriesEnd+.08, .615, "Computing the square root", now); break;
                    case "divide": Phase(key, .615, .80, "Dividing and checking the result", now); break;
                    case "decimal": Phase(key, .80, 1, "Converting decimal digits", now); break;
                    case "write": Phase(key, 0, 1, "Writing and checking the file", now); break;
                }
            }
            if (key != code) return;
            if (total > 0) part = Math.Min(1, (double)done / total);
            if (key == "decimal" && !second) Converted = Math.Min(Size, done);
            if (f[2] == "end") {
                Fraction = Math.Max(Fraction, hi);
                active = false;
                if (hi >= .05 && now > .05) {
                    double measured = Math.Max(0, now - baseline) / hi + baseline;
                    forecast = previous > 0 ? .65 * measured + .35 * previous : measured;
                }
            }
        }

        // The live clocks can update more often than the graph.
        internal bool Tick(double now)
        {
            Elapsed = now;
            if (active) {
                if (code == "series" && !second && part >= .04 && now > since) {
                    double sample = since + (now - since) / Math.Max(.001, part * (hi - lo));
                    forecast = previous > 0 ? .4 * sample + .6 * previous : sample;
                }
                double p = part;
                if (code != "series" && forecast > 0) {
                    double expected = Math.Max(.05, (hi - lo) * forecast);
                    p = Math.Max(p, .94 * (1 - Math.Exp(-(now - since) / expected)));
                }
                Fraction = Math.Max(Fraction, lo + (hi - lo) * Math.Min(.999, p));
            }
            if (forecast > 0 && Fraction > .005) {
                double remaining = Math.Max(forecast - now, (1 - Fraction) * forecast * .4);
                Remaining = Math.Max(1e-9, remaining);
            }
            if (now - Points[Points.Count - 1].X < .15) return false;
            // The graph is decimated on long runs. Keep a separate, bounded
            // three-second window so its resampling never changes the rate.
            while (recent.Count > 0 && now - recent.Peek().X > 3) recent.Dequeue();
            if (recent.Count > 0) {
                var oldest = recent.Peek();
                Rate = Size * Math.Max(0, Fraction - oldest.Y) / (now - oldest.X);
            } else Rate = 0;
            recent.Enqueue(new Point(now, Fraction));
            Add(now);
            return true;
        }

        void Add(double now)
        {
            if (Points.Count >= 512) {
                for (int i = 1; i < 256; i++) Points[i] = Points[2 * i];
                Points.RemoveRange(256, Points.Count - 256);
            }
            Points.Add(new Point(now, Fraction));
        }

        internal void Finish(double seconds)
        {
            Stage = "Batch saved and checked";
            Fraction = 1;
            Converted = Size;
            Remaining = 0;
            Elapsed = seconds;
            Rate = seconds > 0 ? Size / seconds : -1;
            active = false;
            Add(seconds);
        }
    }
}
