# PiForge

Calculate π to a chosen number of decimal places on your own CPU. PiForge uses parallel Chudnovsky binary splitting, integer arithmetic and an optional second calculation with Ramanujan's formula.

**Try 1m** for a million decimal places. The leading 3 doesn't count. The program truncates the expansion, so three places give `3.141`.

## Run on Windows

1. Sign into GitHub and open [Windows builds](https://github.com/Impulse188/rust-based-Pi-digit-finder/actions/workflows/windows.yml). Open a successful run and download **PiForge-Windows-x64** under **Artifacts**.
2. Extract the ZIP to a writable folder. Double-click **Start PiForge.cmd**.
3. Enter a count such as `50000`, `250k` or `1m`. Choose **Y** for the slower check with a second formula. Press Enter for the standard checks.
4. Open the resulting text file. Entering the same count again lets you check the existing file or choose a new name.

The prebuilt executable runs without installing Rust. To build from the source ZIP, install Rust as described below, extract the source, then open the same launcher. The source launcher runs the regular tests before starting the program.

## PowerShell examples

Run these in the extracted binary folder.

| Goal | Command |
|---|---|
| Show 50 decimal places | `.\piforge.exe 50 --stdout --quiet` |
| Save a million places | `.\piforge.exe 1m` |
| Compare both formulas before saving | `.\piforge.exe 1m --verify -o checked.txt` |
| Check every byte of an existing result | `.\piforge.exe 1m --check checked.txt` |
| Limit the calculation to four workers | `.\piforge.exe 250k -j 4 -o quarter.txt` |
| List all options | `.\piforge.exe --help` |

On Linux and macOS, use `./piforge` in place of `.\piforge.exe`. Run without arguments for interactive mode. With redirected standard input and no arguments the program prints help.

The progress bar reports completed series work, weighted by the sizes of the merges. Other stages display the elapsed time and a spinner. Redirected logs show stage changes. Progress goes to standard error. `--stdout` writes the complete result to standard output. Use `-o` for a file with byte-exact formatting, especially with older PowerShell versions.

## What the checks cover

- **Every calculation** checks the series using two primes, validates the square root and division remainders, checks the decimal conversion and compares up to 1,000 decimal places with an MPFR reference. It retries with more digits if the final place is ambiguous.
- **Every saved file** is read back and compared byte for byte before it gets the requested filename. Existing files are never overwritten.
- **`--verify`** computes all the requested digits again with Ramanujan's formula. The program only emits a result if the two calculations agree.
- **`--check`** takes the expected decimal count and an existing file. It checks the length and then compares every byte with a freshly computed Ramanujan result. A mismatch, I/O error or failed check gives a nonzero exit status. The file stays untouched.

See [MATH.md](MATH.md) for the error bound and limitations of the checks.

## Output and resources

The default filename is `pi-<count>.txt` in the current working directory. The file contains ASCII `3.`, the requested digits and a single LF. Zero places produce `3` and LF. Extra whitespace, a byte-order mark or CRLF will fail a strict file check.

One million places occupy 1,000,003 bytes. The reference SHA-256 for that exact file is

```text
b50ea720602439dcb8a56265b75fadfa4d0a0fbd46d9705693dde14b8a053fb0
```

You can confirm it in PowerShell with `Get-FileHash .\pi-1000000.txt -Algorithm SHA256`.

The input limit is 1,000,000,000 decimal places. That limit protects the size calculations. Practical capacity depends on RAM and CPU. Big integers and temporary products use much more memory than the text file. Start with a million and increase gradually on a 64-bit machine. Lower `--threads` to reduce concurrent temporary allocations. Out-of-memory termination is possible. There is no checkpoint or resume feature.

## Build from source

Install [stable Rust and Cargo](https://rust-lang.org/tools/install/) and a native linker. On Windows, accept the recommended Visual Studio C++ Build Tools if prompted. Use current stable Rust, at least 1.90. The first build downloads dependencies. Neither Python nor a system installation of GMP or MPFR is needed to run PiForge.

From the folder containing `Cargo.toml`, run

```sh
cargo test --release
cargo build --release
cargo run --release -- 1m --verify
```

The executable is in `target/release/`. For the full suite including the million-place comparison, run

```sh
cargo test --release -- --include-ignored
```

For a build tuned to the CPU of the machine where it will run, set `RUSTFLAGS` to `-C target-cpu=native` before building. Leave it unset when moving the executable between machines.

The tests include reference digests at 15 precisions, forced arithmetic errors, ambiguous guard digits, agreement across worker counts, changed digits, file length errors and overwrite protection. The Windows workflow also runs the optimized executable, checks the million-place file against the reference SHA-256 and verifies that file with the second formula.
