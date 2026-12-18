@echo off
setlocal
pushd "%~dp0" || exit /b 1
if exist "piforge.exe" goto binary
where cargo >nul 2>&1
if errorlevel 1 goto missing
echo Building and testing PiForge. The first run downloads Rust dependencies.
cargo test --release
if errorlevel 1 goto failed
cargo run --release
if errorlevel 1 goto failed
goto done
:binary
".\piforge.exe"
if errorlevel 1 goto failed
goto done
:missing
echo Install stable Rust from https://rustup.rs/ and the suggested C++ build tools.
echo Then close this window and open the launcher again.
goto failed
:done
popd
pause
exit /b 0
:failed
popd
pause
exit /b 1
