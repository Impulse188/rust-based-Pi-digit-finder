@echo off
setlocal
pushd "%~dp0" || exit /b 1
if exist "piforge.exe" goto binary
where cargo >nul 2>&1
if errorlevel 1 goto missing
cargo run --release --locked -- 1m --benchmark --cuda --gpu-name 5080
goto finish
:binary
".\piforge.exe" 1m --benchmark --cuda --gpu-name 5080
goto finish
:missing
echo Install stable Rust from https://rustup.rs/ or extract the Windows build.
popd
pause
exit /b 1
:finish
set "status=%errorlevel%"
popd
pause
exit /b %status%
