# PiForge Desktop 4.2.1

Calculate π, Euler’s number e, or the natural logarithm of 2 or 10. The Rust engine uses parallel CPU workers for every constant and can offload large π multiplications to a dedicated GPU. Digits are truncated. Three decimal places of π give `3.141`.

## Desktop downloads

[PiForge 4.2.1 on GitHub Releases](https://github.com/Impulse188/rust-based-Pi-digit-finder/releases/tag/v4.2.1) includes both desktop builds and their SHA-256 checksums.

### Apple Silicon

1. Download **PiForge-4.2.1-macOS-arm64.zip** on a Mac with an M-series processor and macOS 13 Ventura or later.
2. Extract the ZIP and drag **PiForge.app** to Applications. It includes the Rust engine and ARM64 GMP. The app has an ad hoc signature and has not been notarized by Apple. Check the download against **SHA256SUMS.txt** and review [Apple’s guidance on downloaded apps](https://support.apple.com/en-us/102445) if macOS displays a warning.
3. Open the app, choose π, e, ln(2) or ln(10), enter a digit count and choose **Calculate**. Select **Show in Finder** to locate the checked result. **Next batch** starts after the previous result. **Speed test** runs a checked π calculation from zero without saving output.
4. Use **Keep checkpoints** to retain reusable series work. Choose the same output folder in a later session to reuse it. Elapsed time and the batch count apply to the current session.

The Mac app uses the multithreaded CPU. The GPU selector, saved Windows session format, CPU versus GPU comparison and optional y-cruncher launcher are Windows desktop features. The bundled CLI is at `/Applications/PiForge.app/Contents/MacOS/piforge`. See the [Mac quick start](mac/ReadMe.txt).

### Windows x64

1. Download **PiForge-4.2.1-Windows-x64.zip** from [GitHub Releases](https://github.com/Impulse188/rust-based-Pi-digit-finder/releases/tag/v4.2.1).
2. Extract the entire ZIP and open **PiForge Desktop.exe**. Keep **piforge.exe** and **libgmp-10.dll** beside it.
3. Select the constant in the title bar. Enter **Digits per batch**, such as `10M`. Leave **Start after** at zero, or enter a count of decimal places to skip.
4. For π, choose **Auto**, a detected GPU or **CPU only**. **Use file** checks a decimal prefix during the first batch. **Extra verification** repeats the calculation with Ramanujan’s formula.
5. Choose a parent folder under **Save location** and click **Start calculation**.

| Constant | CLI value | Maximum end position, including skipped places | Compute options |
|---|---|---|---|
| π | `pi` (default) | 10T | CPU or CPU with CUDA or OpenCL |
| Euler’s number | `e` | 100M | CPU in RAM |
| Natural logarithm of 2 | `ln2` | 100M | CPU in RAM |
| Natural logarithm of 10 | `ln10` | 100M | CPU in RAM |

For a new π session, the default **Fast RAM mode** uses RAM through 1B places. It switches to **Hybrid RAM + SSD** above 1B through 10B and to reusable checkpoints above 10B. Turn the fast option off before starting if you want series checkpoints from the first batch. Older sessions keep their original storage policy. Limits include any skipped places. Check that your machine has enough memory and storage before a large run.

The optional **GMP 6.3.0** DLL accelerates CPU arithmetic. If it is absent, PiForge falls back to portable Rust arithmetic. The Windows ZIP includes the original GMP source archive, build script, credits and GPL and LGPL license texts in the `GMP` folder.

### Native CPU and GPU speed test

In a **New session**, select π, leave **Start after** at zero and enter **100M**. Select a dedicated GPU and click **Speed test**. Turn on **Compare with a CPU-only run first** and click **Run test**. The two passes use the same digit count, checks and default worker count. The CPU pass runs first. Each pass resets the timer. The result reports how much the elapsed engine time changed relative to the CPU pass. This comparison is available for a specific card at 100K through 1B. Leave it off for a single run. A pinned GPU must finish at least one checked product. Auto can use the CPU alone. See the product count when the run finishes.

The speed test uses the native Rust engine. It converts and checks all decimal places, releasing each block after the check. It writes no digit file or batch history. Engine time starts after setup and GPU calibration and includes conversion and arithmetic checks. The usual **Start calculation** button saves and reads back the result.

While a test runs, **Series work** counts completed units in the splitting tree. The **overall** bar estimates progress with fixed stage weights. A full speed test allocates about 2% to setup and reaches about 33% after the series. A large merge can take much longer than its share of these units. Do not extrapolate remaining time from the percentage. Estimated digits per second uses a moving three-second window. After a completed pass, the readout uses checked digits divided by engine time.

**GPU with transfers** accumulates the time spent inside successful device calls, including uploads, kernels and downloads. **CUDA transforms** measures part of that interval on the CUDA stream. Both can overlap CPU work. **Peak SSD mapped** tracks the largest simultaneous file reservations. It does not measure data physically written. **Copy result** includes completed stage times. If you cancel after computation starts, **Copy details** labels the test incomplete and keeps the counters without including the folder path.

Try **1B** before **10B**. For runs above 1B, choose an SSD with room for temporary scratch under **Save location**. Prefer an unsynced folder such as `D:\PiScratch`. A OneDrive warning leaves your selected folder unchanged. Plan for roughly 160 GB free for a 10B speed test. The available memory, SSD and cooling all matter. In the 10B dialog, enter your own y-cruncher **Total Computation Time** in seconds for a comparison. A five-minute result requires over 33.33 million checked decimal places per second sustained through 10B. A 100M burst cannot establish that rate.

The equivalent commands from the extracted Windows folder are

```powershell
.\piforge.exe 100m --speed-test --cpu
.\piforge.exe 100m --speed-test --cuda
.\piforge.exe 10b --speed-test --gpu-device cuda:0 --work-dir D:\PiScratch
```

Replace the device ID with the one reported by `--list-gpus`. Use `--threads N` for a manual worker count. Automatic scheduling keeps the operating system free to balance performance and efficiency cores.

### Optional y-cruncher comparison

Click **y-cruncher** at the top of the app or open **PiForge CPU.exe**. This optional Windows tool runs Alexander J. Yee’s [official y-cruncher Windows release](https://github.com/Mysticial/y-cruncher/releases/tag/v0.8.7.9547b) as a separate CPU process. It uses the engine’s automatic CPU selection and parallelism. The main PiForge window runs the Rust engine with its own checks, sessions and optional GPU acceleration.

1. Choose **Browse** to select an extracted `y-cruncher.exe`. Alternatively, review the [license](https://www.numberworld.org/y-cruncher/license.html) and choose **Get official build**. The installer checks the downloaded ZIP against a pinned SHA-256 before extracting to `%LOCALAPPDATA%\PiForge\v0.8.7.9547b`. The third-party engine is an optional download. The tool reuses an existing installation on subsequent runs.
2. Plug in the laptop and close other heavy applications. Start **1B** for a quick estimate or **5B** for a sustained-speed estimate. Use the same power mode throughout. The estimates use approximate ratios from the [published laptop results](https://www.numberworld.org/y-cruncher/). They multiply the 1B time by 13.7–18.2 or the 5B time by 2.15–2.55. A 5B time around 117 seconds or less is encouraging. Memory pressure and thermal limits can change the outcome.
3. Select **10B • Benchmark without saving digits** for the timed test. Select **10B • Save and verify decimal digits** to write about 10 GB of text and run y-cruncher’s base-conversion and decimal-output checks. Both use RAM and require sufficient free memory. The five-minute target applies to **Compute time**. **Elapsed** includes startup, output and verification.
4. Use **Open latest run** for the log and any digit file. Each run gets its own folder. These stand-alone runs do not change PiForge batch history or generate Rust checkpoints. The launcher requires a successful spot check at the requested position and a timed result. For saved runs it also checks the verification steps, the first 40 decimal places and the final 50 digits against the calculation log. PiForge’s independent Ramanujan check is available separately in the main app.

The optional CPU tool does not send work to the graphics card. For CUDA or OpenCL, choose a device in the main window. To compare CPU and NVIDIA performance on your machine, run **Benchmark 100M.cmd**.

### Read progress

**Digits/s** shows estimated speed over the most recent three seconds of batch progress. PiForge converts decimal digits late in the calculation, so the live rate is marked with ≈. When the batch finishes, **digits/s avg** uses its verified digit count divided by the full elapsed time, including verification and output. A new batch starts a fresh measurement.

**Total elapsed** adds the active batch to the time spent on all saved batches in this session. It excludes idle gaps, opening the session, and stopped or failed attempts. Click the **Batch** button to see each saved batch's size, elapsed time and average speed, newest first. The checks folder keeps a small timing record alongside each file checksum. Earlier versions did not record time. An asterisk beside **Total elapsed** indicates missing timing records. These batches still count towards saved digits and show a dash in the history.

**Batch elapsed** measures the full batch, including starting the worker and saving and checking the file. Timers adapt to the measured duration. For example, `00:03.042` means 3 seconds and 42 milliseconds. Below one second they switch to milliseconds, microseconds (µs) or nanoseconds (ns). At one minute the display switches to minutes and seconds.

**Time left (est.)** forecasts the current batch using measured series work, completed stages and the previous batch duration. The graph and large number estimate progress. A change of precision or a slow disk can affect the forecast.

When a batch finishes, the ETA becomes **Compute time**. Below 100 ms, this readout uses microseconds with three decimal places. Below 1 µs it uses nanoseconds. This adds up the measured durations of the Rust series, merge, audit, square root, division and decimal conversion stages, including extra verification when enabled. It excludes launching the worker, GPU calibration, separately timed checkpoint operations and final file output. I/O inside an individual stage still counts. Hover over either completed time for the value in nanoseconds. The computer's timer resolution limits the accuracy.

**Converted** counts fractional decimal positions formatted for the current batch. It can stay at zero until the final calculation stages. The parallel converter counts finished blocks even if they finish out of order. The single-step converter reports all positions together. **Total saved** counts only the files published in this session after verification. The initial preview is a static reference. Subsequent previews show up to 100 digits from the latest saved file. GPU runs report the active device and completed products along the bottom. CUDA also reports event time.

### Adaptive sizing

Start with any batch size within your limits. Turn on **Adaptive sizing** to fill in the next size after a successful save. Turn on **Continue automatically** as well to start each suggested batch without clicking **Next batch**. The two switches are independent. You can turn either off during a calculation.

**Limits** lets you set the maximum digits per batch (default 100M), a growth threshold (default 60 seconds), and an optional absolute stopping position. After skipping 10M places, a stop at 100M allows 90M new digits. If the first batch would exceed a limit, lower its size or change the limit. PiForge shortens the last automatic batch to reach your target exactly.

PiForge multiplies the last checked batch size by the growth threshold divided by the elapsed seconds, rounding down to whole digits. Growth is limited to 2×. For example, a 10M batch taking 20 seconds suggests 20M, and a 10M batch taking 48 seconds suggests 12.5M. At 60 seconds or more, or when timing data is missing, it holds the size steady. The threshold controls growth and cannot guarantee a completion time.

Suggestions respect the selected constant’s end-position limit and estimated free disk space. RAM batches need disk space for the output. Checkpoint batches also allow for scratch space and saved arithmetic. The desktop allows 16 bytes per place for hybrid scratch or 36 for checkpoints, rising to 24 or 60 respectively with extra verification. It checks disk space at hybrid batch boundaries and warns if a RAM batch may exceed available memory. Actual usage can vary.

An applied manual size within the limits overrides the next suggestion once. Growth then uses that batch’s measured time. On reopening, both switches start off and the limits return to their defaults. Enable adaptive sizing to use the last recorded time.

### Continue a calculation

- Edit **Next batch size** and click **Next batch**. The value is the number of additional decimal places. After saving 10M, entering 25M computes places 10,000,001 through 35,000,000. The current graph always represents its own batch.
- Turn on **Continue automatically** to repeat the selected size or use adaptive suggestions. While running, type a new count and click **Apply** or press **Enter**. A preset queues its value immediately. The change takes effect at the next batch boundary. If an edit is still pending when PiForge is ready to continue, it pauses so you can finish typing. Switch off automatic continuation to finish the active batch and stop. **Stop now** cancels unfinished work after confirmation.
- Each session has its own folder. Files are named by constant and inclusive decimal positions. Starting at zero with a size of 10M produces digits 1–10,000,000 followed by 10,000,001–20,000,000. Only a file starting at position one includes the integer part and decimal point. Every file ends with LF. Existing outputs are never overwritten.
- Use **Open folder** to find the results. To resume after closing the app, use **Open session** and select `session.piforge`. PiForge validates SHA-256 checksums, lengths and file order before continuing. Keep the entire folder, including `checks` and any `.piforge-v2` directory. Version 4 opens version 3 sessions as π calculations with checkpoints. Reopening restores the last saved size. Use **New session** to change the constant, starting point, RAM mode or extra verification.
- RAM and hybrid runs recalculate to the full end position. Checkpoint runs reuse completed series work, but final arithmetic still scales with the end position. Later batches can take longer. Workspace estimates exclude previous output files and are approximate. If the initial prefix file was selected but the first batch was interrupted, reopening uses the stored offset and any available checkpoints. Select the prefix again in a new session if you need to verify that particular file.

## PowerShell examples

Run these in the extracted binary folder. Use `--constant pi`, `--constant e`, `--constant ln2` or `--constant ln10`. The three additional constants support `--start` for a range. File prefixes, checkpoints, GPU selection and the second-formula checks apply only to π.

| Goal | Command |
|---|---|
| Show 50 places of e | `.\piforge.exe 50 --constant e --stdout --quiet` |
| Save 1M places of ln(2) | `.\piforge.exe 1m --constant ln2 -o log-two.txt` |
| Show places 101–120 of ln(10) | `.\piforge.exe 20 --constant ln10 --start 100 --stdout --quiet` |
| Show 50 places of π | `.\piforge.exe 50 --stdout --quiet` |
| Save a million places | `.\piforge.exe 1m` |
| Compare both formulas before saving | `.\piforge.exe 1m --verify -o checked.txt` |
| Check every byte of an existing result | `.\piforge.exe 1m --check checked.txt` |
| Limit the calculation to four workers | `.\piforge.exe 250k -j 4 -o quarter.txt` |
| List all options | `.\piforge.exe --help` |

On Linux and macOS, use `./piforge` in place of `.\piforge.exe`. Run without arguments for interactive mode. With redirected standard input and no arguments the program prints help.

The progress bar reports completed series work, weighted by the sizes of the merges. Other stages display the elapsed time and a spinner. Redirected logs show stage changes. Progress goes to standard error. `--stdout` writes the complete result to standard output. Use `-o` for a file with byte-exact formatting, especially with older PowerShell versions.

## Choosing a GPU for π

Open **Compute device** to see the graphics cards detected by the Rust engine. Each entry shows the driver’s model name, backend, device number and reported memory. Use **Refresh** after a hardware or driver change. A single NVIDIA card can have both CUDA and OpenCL entries. PiForge uses one GPU per run alongside CPU workers.

- **CUDA** loads the NVIDIA driver and embedded PTX at runtime. PiForge looks for dedicated cards with CUDA compute capability 7.5 or newer. The Windows worker also exports the Optimus high-performance preference.
- **OpenCL** can use compatible dedicated AMD Radeon, Intel Arc and NVIDIA cards. The driver must expose an available little-endian GPU with a compiler and separate device memory. PiForge skips devices reporting unified host memory. Update the vendor driver if a card is missing.
- **Auto** uses the CPU below 100,000 decimal places. For larger calculations, it tries CUDA first, then OpenCL, starting with the largest reported memory in each group. It takes the first card whose exact test products match the CPU and whose test time is under 90% of the CPU time. It can fall back to CPU.
- **Selecting a card** requires that entry to pass its arithmetic checks. PiForge checks the model and reported memory again when each batch starts. A failed check or required GPU error stops the batch. The device numbers come from the drivers and can change. Check the list again after hardware changes.

### Command line

Run these PowerShell commands from the extracted folder. The first lists devices. The second benchmarks an available card against the CPU. The third targets a specific device. Replace `opencl:0` with an ID from your list, such as `cuda:1`.

```powershell
.\piforge.exe --list-gpus
.\piforge.exe 1m --benchmark --gpu
.\piforge.exe 10m --benchmark --gpu-device opencl:0
```

The benchmark compares the two results and fails if no product reached the device. It excludes startup, calibration and disk output. Use `--cuda` to require native CUDA, `--gpu` to allow either backend, `--gpu-name TEXT` to require a matching model, or `--cpu` to skip GPU probing. For jobs from 3M places, calibration measures operands just above a transform boundary when the device has room, covering the extra padding. The smallest ordinary GPU operation has at least 8,192 words per operand. Both automatic and manual selections limit the GPU queue by worker count and transform size. With eight or more workers, up to two regular products can occupy or wait for the device. When the queue fills, other CPU workers keep multiplying. CUDA and OpenCL pack product words and carry flags on the device to reduce transfer size. The GPU can start another product while the CPU resolves carries and checks the previous result.

- A 24-thread machine uses the available logical processors by default. `--threads 8` limits CPU workers. CPU work includes small products, audits, the final formatting of decimal blocks and the independent Ramanujan check. In explicit GPU mode the final numerator product runs on the GPU even for tiny jobs if it fits.
- When acceleration is enabled, jobs from about 100,000 places that fit the device transform limit can use GPU products for the square root, division and parallel decimal conversion. The program checks exact remainders. If the requested precision exceeds the device capacity for these stages, PiForge retains the CPU algorithms for them and continues to offload eligible series products.

### Measure 100 million places

Double-click **Benchmark 100M.cmd** in the extracted Windows folder. With a compatible NVIDIA card, it runs two full calculations in RAM, first on CPU and then on CPU with CUDA, and checks that all digits match. On a system without a listed CUDA device, it checks a single CPU run. No digit file is saved. To pick one specific card, run `piforge.exe 100m --benchmark --gpu-device cuda:0` with its listed ID.

For repeatable laptop results, connect AC power, use the same power mode and close other heavy workloads. Run the benchmark three times and compare median times. The benchmark includes conversion to decimal and built-in arithmetic checks. It excludes GPU calibration, program startup, a second independent formula and file output. Use a fresh session with zero skipped digits when comparing with the desktop app. A continuation at 100M plus an additional 100M is a 200M-precision calculation.

### Measured CPU results

The [4.1 and 4.2 comparison](https://github.com/Impulse188/rust-based-Pi-digit-finder/actions/runs/52549537561) used four virtual CPUs on the same Intel Xeon 6975P-C Linux runner. Both releases used the same Rust toolchain, GMP, four CPU workers and RAM mode. Each 10M run followed a 100K warm-up. Elapsed time includes decimal conversion, arithmetic checks, writing and file readback. GNU time reported peak resident memory.

| Places of π | 4.1 elapsed | 4.2 elapsed | 4.1 peak | 4.2 peak |
|---|---:|---:|---:|---:|
| 10M | 2.62 s | 2.29 s | 143.4 MiB | 130.0 MiB |
| 100M | 40.13 s | 33.46 s | 1,222.0 MiB | 1,009.4 MiB |

At 100M, elapsed time fell 16.6% and peak memory fell 17.4% in this comparison. Both files matched byte for byte. A separate 100M native speed test kept all decimal checks and passed with 24 workers on the same four virtual CPUs. The 10M forced-spill test used 69 SSD mappings and no heap fallbacks. These checks establish correctness on the tested inputs. A physical CUDA card and a full 10B calculation still need to be timed on the intended hardware.

The 100M file contains 100,000,003 bytes. Its SHA-256 matched a separate computation using MPFR 4.2.2, with lower and upper bounds giving identical truncated digits. The [manual benchmark](.github/workflows/benchmark.yml) checks this digest. To regenerate it, run the following from `reference/` on Linux with libmpfr.so.6.

```sh
python3 -c 'from generate import exact, sha256; print(sha256(b"3."+exact(100000000)[1:]+bytes([10])).hexdigest())'
```

### What changed in 4.2

Large full π runs use a binary square root, a binary quotient and a direct conversion to decimal. A single value with 10B decimal places of precision takes about 4.15 GB in packed binary words, before working space. The engine cancels common factors at additional levels of the series tree, fuses pairs of terms and reuses multiplication scratch. Large products can be split between CPU workers and the selected device. CUDA squares upload their input once. Large GPU products overlap with CPU checks. Decimal verification detects AVX2 at runtime and keeps a scalar fallback.

### Changes in 4.1

RAM and hybrid calculations use tighter bounds on the number of terms. They skip an unused final product while retaining its modular checks. Large balanced CPU multiplications can use another level of parallelism with at least eight workers. The engine reduces temporary storage in Newton iteration, releases large operands earlier, avoids writing surplus decimal padding and inserts the decimal point without shifting the entire wide result. Smaller products can still use a GPU when the full operation exceeds device limits.

### Arithmetic introduced in 4.0

PiForge removes predictable exact factors before multiplying, keeps powers of two as shifts and overlaps the square root with independent series work. CPU workers also share the modular checks. Decimal conversion uses a parallel scaled remainder tree with a shared reciprocal at the top. The GPU now returns packed limbs and carry flags, which reduces the return payload by about 72% for large products. Timing and verification cover the full calculation. Actual speed depends on the workload and the hardware.

For background, see y-cruncher’s articles on [large multiplication](https://www.numberworld.org/y-cruncher/internals/multiplication.html), [binary splitting](https://www.numberworld.org/y-cruncher/internals/binary-splitting.html) and [radix conversion](https://www.numberworld.org/y-cruncher/internals/radix-conversion.html). PiForge implements its own algorithms in Rust, using optional GMP routines for x64 CPU arithmetic. See [the arithmetic notes](MATH.md) for the checks and error bounds.

### Check GPU activity

Read the device name and the `products completed on` total. Each stage displays its own product count and CUDA event time when work reaches CUDA. These counts exclude startup tests. CUDA events measure elapsed time on the compute stream between the start of unpacking and the end of result packing. They exclude the input and output transfers and the CPU carry checks. They can include scheduling gaps. The timing is in milliseconds, separate from overall elapsed time and device-wide utilization.

In Windows Task Manager, open **Performance**, select your dedicated GPU, and click a graph title to choose **CUDA** or **Compute** if available. Windows can display other GPU engines by default. On NVIDIA systems, you can also run `nvidia-smi -lms 250` in a separate terminal and press Ctrl+C to stop it. Brief bursts can be hard to see on a sampled graph. An integrated graphics graph can show unrelated activity.

See [Microsoft's Task Manager guide](https://devblogs.microsoft.com/directx/gpus-in-the-task-manager/), [NVIDIA system monitoring](https://docs.nvidia.com/deploy/nvidia-smi/index.html) and [CUDA events](https://docs.nvidia.com/cuda/cuda-driver-api/group__CUDA__EVENT.html).

For CUDA, use a recent NVIDIA driver. The binary requires no CUDA Toolkit. The [kernel workflow](.github/workflows/cuda.yml) rebuilds the PTX from the CUDA source with NVIDIA NVRTC and checks it with ptxas. For an actual hardware test from source, set `$env:PIFORGE_TEST_CUDA = '1'` and run `cargo test --release --bin piforge cuda::tests -- --nocapture`. CI also runs the OpenCL arithmetic through PoCL on a CPU. These checks do not measure performance on a physical NVIDIA card.

## Continue π or extract a range

```powershell
.\piforge.exe 1m --work-dir work --verify
.\piforge.exe 100 --prefix pi-1000000.txt --resume work --verify
.\piforge.exe 100 --start 1B --work-dir big --plan
.\piforge.exe 100 --start 3.14T --work-dir big --plan
```

The first command creates a decimal file and saves series state. The second reuses both and returns positions 1,000,001 through 1,000,100 in a new file. The last two commands only estimate resources. Remove `--plan` to calculate. A base-10 suffix is exact, so `3.14T` skips 3,140,000,000,000 fractional digits.

| Input | What is reused |
|---|---|
| `--start N` | Skip N decimals in the output. The positional number counts additional places. |
| `--prefix FILE` | Supply the high quotient and infer the offset. The residual must prove the supplied prefix correct. If both options appear, the length must match the offset. |
| `--work-dir DIR` or `--resume DIR` | Load matching binary series state automatically, or start a fresh series if no snapshot exists. A larger target computes the missing series interval and rechecks the combined sum. |

A plain digit file cannot reconstruct all the state used by binary splitting. A range requires arithmetic to the end position, including the square root. Checkpoints skip completed series work. The modular audit still covers the entire series. A supplied text prefix must be `3` or `3.` followed by uninterrupted ASCII decimal digits, with an optional LF or CRLF. The original stays untouched. Range output contains only the requested digits including any leading zeros and a final LF. Use `--verify` to check a range. `--check` accepts the full canonical output format.

## SSD workspace and recovery for π

For a one-off calculation, add `--hybrid` to enable RAM with temporary SSD spill. To inspect the estimate without allocating the workspace, run

```powershell
.\piforge.exe 10B --hybrid --work-dir D:\PiScratch --plan
```

The temporary `.piforge-hybrid` directory has no resumable series state. The default soft budget for tracked Rust heap allocations uses half of available memory up to 36 GiB available. Above that, it reserves 18 GiB for other consumers and caps the heap budget at 36 GiB. Eligible allocations of at least 8 MiB can spill to disk when the budget is exceeded. Set `PIFORGE_RAM_MIB` to override the budget. Native scratch, small allocations, failed mappings and the OS file cache can increase memory usage. At 10B positions from zero plan for about 170 GB of available SSD space including output, or 250 GB with a second formula. These are estimates.

For checkpoints, omit `--hybrid` and specify `--work-dir`. The workspace holds a locked `.piforge-v2` subdirectory. Completed tiles are saved separately until the entire prefix passes arithmetic checks. The program validates formula, range, version, sizes and SHA-256 before using a saved state. Interrupted calculations restart from the completed tiles for the same request. Interrupted final division and conversion restart from the saved sum. Reuse the same directory and command. For a much smaller target use another directory. Keep all checkpoint files until you have verified your output.

On 64-bit Windows, Linux and macOS the workspace also backs large temporary allocations with local files. The OS controls resident memory. These files are separate from persistent checkpoints. Above one billion total places the regular CLI defaults to `pi-work` and lowers the mapping threshold from 64 MiB to 8 MiB. Set `PIFORGE_MAP_MIB` to 1 through 1024 to change the threshold. Unsupported mapping reservations may fall back to the heap. The live byte count measures mappings, not physical writes.

Use a local SSD with sufficient free space. Estimates are approximate. Full verification stores a second series state. A full drive, memory pressure or filesystem limit can interrupt a job. Start with a modest run, check actual usage and use `--plan` before scaling up. At trillion-digit offsets, storage requirements alone can exceed the capacity of a laptop by orders of magnitude.

## What the checks cover

- **π** uses Chudnovsky binary splitting, checks the series using two primes, validates the square root and division remainders, checks the decimal conversion and compares any overlap with the first 1,000 places against an MPFR reference. It retries with more digits if the final place is ambiguous.
- **e** uses a factorial series. **ln(2)** and **ln(10)** combine four rapidly converging inverse hyperbolic tangent series. Each calculation checks the series and division using modular arithmetic, validates conversion, compares up to 100 decimal places with known digits and retries with more guard digits near a rounding boundary.
- **Every saved file** is read back and compared byte for byte before it gets the requested filename. Existing files are never overwritten.
- **`--verify`** computes all the requested digits again with Ramanujan's formula. The program only emits a result if the two calculations agree.
- **`--check`** takes the expected decimal count and an existing file. It checks the length and then compares every byte with a freshly computed Ramanujan result. A mismatch, I/O error or failed check gives a nonzero exit status. The file stays untouched.

See [MATH.md](MATH.md) for the error bound and limitations of the checks.

## Output and resources

For π the default filename is `pi-<count>.txt` in the current working directory. The file contains ASCII `3.`, the requested digits and a single LF. Zero places produce `3` and LF. Extra whitespace, a byte-order mark or CRLF will fail a strict file check.

One million places occupy 1,000,003 bytes. The reference SHA-256 for that exact file is

```text
b50ea720602439dcb8a56265b75fadfa4d0a0fbd46d9705693dde14b8a053fb0
```

You can confirm it in PowerShell with `Get-FileHash .\pi-1000000.txt -Algorithm SHA256`.

The π input ceiling is 10 trillion total decimal places including offsets. Routine CI checks 10 million places against MPFR. The separate CPU benchmark checks 100 million places. Physical capacity and completion times at larger scales depend on your hardware.

## Build from source

Install [stable Rust and Cargo](https://rust-lang.org/tools/install/) and a native linker. On Windows, accept the recommended Visual Studio C++ Build Tools if prompted. Use current stable Rust, at least 1.90. The first build downloads dependencies. Neither Python nor a system installation of GMP or MPFR is needed to run PiForge.

From the folder containing `Cargo.toml`, run

```sh
cargo test --release --locked
cargo build --release --locked
cargo run --release -- 1m --verify
```

The Rust executable is in `target/release/`. On 64-bit Windows, build the desktop application next with the included PowerShell script. It uses the .NET Framework 4.8 C# compiler, WPF for the main display and Windows Forms for the optional CPU tool. Run `y-cruncher.cmd` from a source checkout to build and open just the CPU tool. The optional `-Test` on `build.ps1` runs the Windows integration checks, including actual calculation, continuation and recovery.

```powershell
.\desktop\build.ps1 -Test
& ".\target\release\PiForge Desktop.exe"
```

### Optional native CPU arithmetic

On Apple Silicon, install Xcode command line tools and native stable Rust. From a fresh source checkout, run the following to build the native app, sign it locally, and test it after extracting the ZIP.

```bash
export MACOSX_DEPLOYMENT_TARGET=13.0
bash native/macos-gmp.sh
cargo build --release --locked
bash mac/bundle.sh
```

The ZIP is in `dist-mac/`. See [the Mac workflow](.github/workflows/macos.yml) for the full test suite. The macOS disk allocator unlinks each temporary file before preallocation. Its memory planner uses two thirds of installed unified memory as an initial estimate, then applies the hybrid budget. Actual free memory varies with other applications.

A plain Windows Cargo build works without GMP. To match the packaged performance, place the supplied `libgmp-10.dll` in `target/release/` and beside the unit test binary shown by `cargo test --release --locked --no-run`. Cargo can use a separate build folder for each test executable. The [native build script](native/windows-gmp.sh) builds the replacement DLL from an unmodified, hash-checked source archive with runtime CPU selection. Run `bash native/windows-gmp.sh` on x64 Linux with the packages listed in the script. The result is in `native-out/`. The distribution includes the build script, original source, copyright notices and license texts under `GMP/`. The GNU MP library is dynamically linked and may be replaced with an ABI-compatible version.

On x64 Linux the engine looks for `libgmp.so.10`. Set `PIFORGE_PORTABLE=1` to exercise the portable path. For calculations at or above 100,000 places, the command-line log identifies the active arithmetic backend.

For the full suite including the million-place comparison, run

```sh
cargo test --release -- --include-ignored
```

For a build tuned to the CPU of the machine where it will run, set `RUSTFLAGS` to `-C target-cpu=native` before building. Leave it unset when moving the executable between machines.

The tests include π reference digests at 15 precisions, forced arithmetic errors, ambiguous guard digits, agreement across worker counts, changed digits, file length errors and overwrite protection. The Windows workflow also runs the optimized executable, checks the million-place file against the reference SHA-256 and verifies that file with the second formula.


The new constants have 18 additional MPFR vectors from zero through one million places, including values on either side of the parallel conversion threshold. Regenerate them on x64 Linux with `python3 reference/constants.py`.

An additional Windows test checks the GPU-assisted algorithms at ten million digits with CPU multiplication standing in for hardware. The Linux job checks a ten-million-place CPU result against the MPFR SHA-256 `000ef6ea6a6996252017f7a7698d386bfb5fe9539493c7667cc99a6d6e96b6f1`. To regenerate that value with the same directed-rounding method, run this command in the `reference` directory on 64-bit Linux with libmpfr.so.6 installed.

```sh
python3 -c 'from generate import exact, sha256; print(sha256(b"3."+exact(10000000)[1:]+bytes([10])).hexdigest())'
```
