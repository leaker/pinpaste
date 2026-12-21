# Exercise both package formats using a probe in place of the GUI on a disposable runner.
param([string]$Arch, [string]$RustTarget)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'Use a disposable CI runner' }
$root = Join-Path $env:RUNNER_TEMP "PinPaste upgrade $([guid]::NewGuid())"
New-Item -ItemType Directory -Path $root | Out-Null
$probe = Join-Path $root 'probe.exe'
'fn main() { std::fs::write(std::env::current_exe().unwrap().with_extension("started"),"ok").unwrap(); }' |
    rustc --target $RustTarget -o $probe -
if ($LASTEXITCODE) { throw 'Probe compilation failed' }
$packages = Join-Path $root 'packages'
& "$PSScriptRoot/package-windows.ps1" -Arch $Arch -BinaryPath $probe -OutDir $packages
if ($LASTEXITCODE) { throw 'Probe packaging failed' }
$script = Get-Content -Raw "$PSScriptRoot/../../crates/pinpaste-platform/src/updates/install.ps1"
foreach ($mode in 'portable','setup') {
    $live = Join-Path $root "old $mode"
    $stage = Join-Path $root "download $mode"
    New-Item -ItemType Directory -Path $live,$stage | Out-Null
    $package = Get-ChildItem "$packages/*-$mode.*" | Where-Object Extension -in '.zip','.exe'
    $env:PP_MODE = $mode
    $env:PP_FILE = Join-Path $stage $package.Name
    Copy-Item $package.FullName $env:PP_FILE
    $env:PP_TARGET = Join-Path $live 'pinpaste.exe'
    Copy-Item "$env:SystemRoot/System32/whoami.exe" $env:PP_TARGET
    $env:PP_READY = Join-Path $stage 'ready'
    # Mirror the app's ready handshake even on cold, slow runners.
    $waitReady = 'for ($i=0; $i -lt 600; $i++) { if ([IO.File]::Exists($env:PP_READY)) { exit 0 }; Start-Sleep -Milliseconds 100 }; exit 1'
    $old = Start-Process "$env:SystemRoot/System32/WindowsPowerShell/v1.0/powershell.exe" -ArgumentList '-NoProfile','-NonInteractive','-Command',$waitReady -WindowStyle Hidden -PassThru
    $env:PP_PID = $old.Id
    & "$env:SystemRoot/System32/WindowsPowerShell/v1.0/powershell.exe" -NoProfile -NonInteractive -Command $script
    if ($LASTEXITCODE) { throw "$mode helper failed" }
    $old.WaitForExit()
    if ($old.ExitCode -ne 0) { throw "$mode helper did not signal readiness" }
    for ($i=0; $i -lt 50 -and !(Test-Path "$live/pinpaste.started"); $i++) { Start-Sleep -Milliseconds 200 }
    if (!(Test-Path "$live/pinpaste.started") -or (Test-Path $stage) -or
        (Get-FileHash $probe).Hash -ne (Get-FileHash $env:PP_TARGET).Hash -or
        (Test-Path "$live/.pinpaste-installed") -ne ($mode -eq 'setup')) {
        throw "$mode replacement, launch or cleanup failed"
    }
    Write-Host "Verified $mode replacement and relaunch"
}
