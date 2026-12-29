@echo off
setlocal
pushd "%~dp0" || exit /b 1
if exist "PiForge CPU.exe" goto run
set "fx=%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319"
if not exist "%fx%\csc.exe" goto error
"%fx%\csc.exe" /nologo /platform:x64 /optimize+ /target:winexe /langversion:5 /codepage:65001 /out:"PiForge CPU.exe" /r:System.Windows.Forms.dll /r:System.Drawing.dll /r:System.IO.Compression.dll /r:System.IO.Compression.FileSystem.dll desktop\YCruncher.cs
if errorlevel 1 goto error
:run
start "" "%CD%\PiForge CPU.exe"
popd
exit /b 0
:error
echo Extract the full folder to a writable location. Windows x64 with .NET Framework 4.8 is required.
popd
pause
exit /b 1
