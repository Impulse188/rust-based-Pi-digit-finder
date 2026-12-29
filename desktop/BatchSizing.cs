using System;
using System.Globalization;

namespace PiForge
{
    // All limits are expressed in decimal places. Stop is an absolute
    // position, including any initial offset. Maximum is a batch count.
    internal sealed class BatchSizing
    {
        internal readonly long Maximum, Stop;
        internal readonly int GrowBelow;

        internal BatchSizing(long maximum = 100000000, int seconds = 60, long stop = Session.Max)
        {
            if (maximum < 1 || maximum > Session.Max || stop < 1 || stop > Session.Max)
                throw new FormatException("Choose a count from 1 to 10T.");
            if (seconds < 1 || seconds > 86400)
                throw new FormatException("Enter whole seconds from 1 to 86400.");
            Maximum = maximum;
            GrowBelow = seconds;
            Stop = stop;
        }

        internal static BatchSizing Parse(string maximum, string seconds, string stop)
        {
            int duration;
            if (!Int32.TryParse(seconds.Trim(), NumberStyles.None, CultureInfo.InvariantCulture, out duration))
                throw new FormatException("Enter whole seconds from 1 to 86400.");
            return new BatchSizing(Session.Parse(maximum, false), duration,
                String.IsNullOrWhiteSpace(stop) ? Session.Max : Session.Parse(stop, false));
        }

        internal static string Count(long n)
        {
            long scale = 1000000000000;
            foreach (char suffix in "TBMK") {
                if (n > 0 && n % scale == 0) return (n / scale).ToString(CultureInfo.InvariantCulture) + suffix;
                scale /= 1000;
            }
            return n.ToString(CultureInfo.InvariantCulture);
        }

        internal static long Workspace(long end, bool verify, bool hybrid = false)
        {
            // Keep the estimate in sync with the Rust --plan output.
            return end * (hybrid ? (verify ? 24L : 16L) : (verify ? 60L : 36L));
        }

        internal static long Fits(long after, long free, bool verify, bool ram = false, bool hybrid = false)
        {
            // Estimate the whole next precision plus its output and newline.
            // No credit for reusable checkpoints, whose sizes vary by stage.
            long used = Workspace(after, verify) + (after == 0 ? 3 : 1);
            long disk = free <= used ? 0 : (free - used) / (Workspace(1, verify) + 1);
            if (hybrid && after < Session.HybridLimit) {
                long reserved = Workspace(after, verify, true) + (after == 0 ? 3 : 1);
                long fit = free <= reserved ? 0 : (free - reserved) / (Workspace(1, verify, true) + 1);
                disk = Math.Max(disk, Math.Min(Session.HybridLimit - after, fit));
            }
            if (!ram || after >= Session.RamLimit) return disk;
            // RAM batches need only their output on disk.
            long output = free - (after == 0 ? 3 : 1);
            return Math.Max(disk, Math.Min(Session.RamLimit - after, output));
        }

        internal long Limit(long after)
        {
            return Math.Max(0, Math.Min(Maximum, Stop - after));
        }

        internal long Next(long count, long elapsedNs, long after, long free, bool verify, bool ram = false, bool hybrid = false)
        {
            long limit = Math.Min(Limit(after), Fits(after, free, verify, ram, hybrid));
            if (limit == 0) return 0;
            // Avoid cutting a slow batch into smaller ones. Each extra batch
            // repeats work at full precision. Only hard limits can shrink it.
            long desired = count;
            long threshold = GrowBelow * 1000000000L;
            if (elapsedNs > 0 && elapsedNs < threshold)
                desired = (long)Math.Min(2m * count, (decimal)count * threshold / elapsedNs);
            return Math.Min(desired, limit);
        }
    }
}
