param([switch]$Test)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root "target\release"
New-Item -ItemType Directory -Path $out -Force | Out-Null
$fx = "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319"
$csc = Join-Path $fx 'csc.exe'
$opts = @('/nologo','/optimize+','/platform:x64','/codepage:65001','/langversion:5',
    "/r:$fx\WPF\PresentationFramework.dll", "/r:$fx\WPF\PresentationCore.dll",
    "/r:$fx\WPF\WindowsBase.dll", "/r:$fx\System.Xaml.dll",
    "/r:$fx\System.Windows.Forms.dll", "/r:$fx\System.dll", "/r:$fx\System.Core.dll", "/r:$fx\System.Xml.dll")
$exe = Join-Path $out 'PiForge Desktop.exe'
$ico = Join-Path $out 'PiForge.ico'
[IO.File]::WriteAllBytes($ico, [Convert]::FromBase64String([IO.File]::ReadAllText("$PSScriptRoot\Icon.base64")))
& $csc @opts /target:winexe "/out:$exe" "/win32icon:$ico" "/resource:$PSScriptRoot\Window.xaml,PiForge.UI" "/resource:$root\reference\pi-1000.txt,PiForge.Reference" "$PSScriptRoot\Desktop.cs" "$PSScriptRoot\BatchSizing.cs" "$PSScriptRoot\DeviceChoice.cs" "$PSScriptRoot\Session.cs" "$PSScriptRoot\Meter.cs" "$PSScriptRoot\SpeedTest.cs"
if ($LASTEXITCODE -ne 0) { throw 'Desktop compilation failed.' }
$yc = Join-Path $out 'PiForge CPU.exe'
& $csc /nologo /platform:x64 /optimize+ /target:winexe /langversion:5 /codepage:65001 "/win32icon:$ico" "/out:$yc" /r:System.Windows.Forms.dll /r:System.Drawing.dll /r:System.IO.Compression.dll /r:System.IO.Compression.FileSystem.dll "$PSScriptRoot\YCruncher.cs"
if ($LASTEXITCODE -ne 0) { throw 'CPU tool compilation failed.' }
if ($Test) {
    $check = Start-Process -FilePath $yc -ArgumentList '--test' -PassThru -Wait
    if ($check.ExitCode -ne 0) { throw 'CPU tool command and timing checks failed.' }
    $tests = Join-Path $out "Desktop.Tests.exe"
    & $csc @opts /target:exe "/out:$tests" "/r:$exe" "$PSScriptRoot\Tests.cs"
    if ($LASTEXITCODE -ne 0) { throw 'Desktop test compilation failed.' }
    & $tests "$root\reference\pi-1000.txt" "$root\previews"
    if ($LASTEXITCODE -ne 0) { throw 'Desktop checks failed.' }
}
Write-Output "Built $exe"
