@echo off
setlocal
pushd "%~dp0" || exit /b 1
set "status=1"
set "exe=.\piforge.exe"
if exist "%exe%" goto ready
if not exist "Cargo.toml" goto missing
where cargo >nul 2>&1
if errorlevel 1 goto missing
cargo build --release --locked
if errorlevel 1 goto finish
set "exe=.\target\release\piforge.exe"

:ready
echo PiForge - 100,000,000 decimal places of pi in RAM
echo Times include decimal conversion and arithmetic checks. No digit file is saved.
"%exe%" --list-gpus | "%SystemRoot%\System32\findstr.exe" /b /i /l /c:"cuda:" >nul
if errorlevel 1 goto cpu
echo Running CPU alone, then CPU with CUDA. Both results must agree.
"%exe%" 100m --benchmark --cuda
if errorlevel 1 goto failed
set "status=0"
goto finish

:cpu
echo No compatible CUDA device was listed. Running the CPU check only.
"%exe%" 100m --cpu --stdout >nul
if errorlevel 1 goto failed
echo CPU check passed. No GPU comparison was made.
set "status=0"
goto finish

:failed
echo Benchmark failed. See the engine error above.
goto finish

:missing
echo Extract the entire Windows ZIP, or install stable Rust to build from source.

:finish
popd
pause
exit /b %status%
