PiForge 4.2.1 for Apple Silicon
macOS 13 Ventura or later on an M-series Mac

Unzip the download and drag PiForge.app to Applications. The Rust engine
and its ARM64 arithmetic library are inside the app. No Homebrew, Rust,
Python or additional downloads are needed to run it.

This build has an ad hoc signature. It has no Apple Developer ID signature
or notarization. macOS may ask you to review the app. Check that the ZIP
came from the Impulse188/rust-based-Pi-digit-finder GitHub release and
verify it with the published SHA256SUMS.txt before opening it.

Choose a constant and a number of new decimal places. Start with 1M for
a quick test. Use Calculate to save a checked text file. Choose Show in
Finder to locate it. Start after is a count of existing fractional digits.
For pi, Use file reads the offset from an existing decimal prefix and
checks that prefix during computation.

Next batch starts at the previous endpoint. Automatic continuation keeps
saving new files until stopped or the limit is reached. Adaptive sizing
can grow quick batches up to 100M places. You can change the next size
during a run. New session resets the dashboard and leaves saved files
intact. Working times and the batch count apply to this open session.

All constants use the multithreaded CPU. Extra verification recalculates
pi with another formula. Keep checkpoints stores series data in your
selected folder. Select the same folder and enable checkpoints to reuse
it later. A plain digit file cannot skip all earlier arithmetic.

Speed test measures one checked pi run from zero (100K through 10B).
It does not save digits, create checkpoints or run the second formula.
Live rate, progress and remaining time are estimates. Converted counts
digits formatted so far. The final speed uses the verified digit count.

The app can use temporary space on a local SSD. For a 10B speed test,
allow roughly 160 GB free, and for a normal 10B save allow 170 GB.
Actual resource requirements vary. A computer can run out of memory
even within the numerical limits. Stop automatic runs before leaving
the computer unattended.

For the full command-line options, use the bundled executable
/Applications/PiForge.app/Contents/MacOS/piforge --help

GMP 6.3.0 is dynamically loaded. The accompanying GMP folder contains
its source, build script, license texts and credits. Set PIFORGE_PORTABLE=1
to run the Rust engine without the library.
