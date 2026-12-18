using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;

namespace PiForge
{
    // The engine owns hardware discovery. The GUI forwards a validated ID,
    // never a driver-provided string on the Windows command line.
    internal sealed class DeviceChoice
    {
        internal static readonly DeviceChoice Auto = new DeviceChoice(
            "auto", "Auto", "Test compatible GPUs and compare with CPU", null);
        internal static readonly DeviceChoice Cpu = new DeviceChoice(
            "cpu", "CPU only", "Use parallel CPU workers", null);

        internal readonly string Id, Record;
        public string Title { get; private set; }
        public string Detail { get; private set; }
        public string Label { get; private set; }

        DeviceChoice(string id, string name, string detail, string record)
        {
            Id = id;
            Title = name;
            Detail = detail;
            Record = record;
            Label = record == null ? name : detail.Split(new[] { "   ·" }, StringSplitOptions.None)[0]
                + "  ·  " + name.Replace("NVIDIA GeForce ", "");
        }

        internal static DeviceChoice Parse(string line)
        {
            var fields = line.Split('\t');
            if (fields.Length != 3 || !Regex.IsMatch(fields[0], @"\A(cuda|opencl):[0-9]{1,10}\z") ||
                !Regex.IsMatch(fields[1], @"\A[0-9]+ MiB\z") || String.IsNullOrWhiteSpace(fields[2]))
                throw new InvalidDataException("Invalid GPU record. Keep both PiForge programs from the same ZIP.");
            string kind = fields[0].StartsWith("cuda:", StringComparison.Ordinal) ? "CUDA" : "OpenCL";
            string ordinal = fields[0].Split(':')[1];
            return new DeviceChoice(fields[0], fields[2], kind + " " + ordinal + "   ·   " + fields[1], line);
        }

        internal void Configure(ProcessStartInfo launch)
        {
            launch.EnvironmentVariables.Remove("PIFORGE_GPU_SIGNATURE");
            if (this == Cpu) launch.Arguments += " --cpu";
            if (Record != null) {
                launch.Arguments += " --gpu-device " + Id;
                launch.EnvironmentVariables["PIFORGE_GPU_SIGNATURE"] = Record;
            }
        }

        internal static List<DeviceChoice> Scan()
        {
            var result = new List<DeviceChoice>();
            var info = new ProcessStartInfo(Session.Engine, "--list-gpus") {
                UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true,
                RedirectStandardError = true, StandardOutputEncoding = Encoding.UTF8
            };
            using (var child = Process.Start(info)) {
                var output = child.StandardOutput.ReadToEndAsync();
                var errors = child.StandardError.ReadToEndAsync();
                if (!child.WaitForExit(15000)) {
                    try { child.Kill(); } catch (InvalidOperationException) {}
                    throw new TimeoutException("GPU detection timed out. Check the graphics driver and refresh.");
                }
                if (child.ExitCode != 0) throw new InvalidOperationException("GPU detection failed. " + errors.Result.Trim());
                using (var lines = new StringReader(output.Result)) {
                    string line;
                    while ((line = lines.ReadLine()) != null)
                        if (line.Length > 0) result.Add(Parse(line));
                }
            }
            return result;
        }
    }
}
