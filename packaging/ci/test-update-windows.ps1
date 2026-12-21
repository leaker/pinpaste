#Requires -Version 5.1
# Exercise portable and Inno Setup updates, health ACK, failure rollback, and Authenticode
# publisher consistency using real compiled Rust probes on a disposable CI runner.
param([string]$Arch, [string]$RustTarget)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($env:GITHUB_ACTIONS -ne 'true') {
    throw 'Use a disposable CI runner'
}

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$PythonCmd = Get-Command python -ErrorAction SilentlyContinue
if (-not $PythonCmd) {
    $PythonCmd = Get-Command python3 -ErrorAction SilentlyContinue
}
if (-not $PythonCmd) {
    throw 'python or python3 is required to read workspace metadata'
}
$Version = (& $PythonCmd.Source (Join-Path $PSScriptRoot 'read-metadata.py') --field version).Trim()
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($Version)) {
    throw 'Failed to read workspace version'
}

function Invoke-BoundedProcess {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [string[]]$ArgumentList = @(),
        [int]$TimeoutMs = 90000
    )
    $psi = [System.Diagnostics.ProcessStartInfo]::new($FilePath)
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    foreach ($a in $ArgumentList) {
        [void]$psi.ArgumentList.Add($a)
    }
    $proc = [System.Diagnostics.Process]::Start($psi)
    $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
    $stderrTask = $proc.StandardError.ReadToEndAsync()
    if (-not $proc.WaitForExit($TimeoutMs)) {
        try { $proc.Kill($true) } catch {}
        throw "Process timed out after ${TimeoutMs}ms: $FilePath $($ArgumentList -join ' ')"
    }
    $proc.WaitForExit()
    return [pscustomobject]@{
        ExitCode = $proc.ExitCode
        StdOut   = $stdoutTask.GetAwaiter().GetResult()
        StdErr   = $stderrTask.GetAwaiter().GetResult()
    }
}

function Wait-FileContent {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [int]$TimeoutMs = 15000
    )
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
        if (Test-Path -LiteralPath $Path) {
            try {
                $txt = [System.IO.File]::ReadAllText($Path)
                if ($txt.Length -gt 0) {
                    return $txt
                }
            } catch {}
        }
        Start-Sleep -Milliseconds 50
    }
    throw "Timed out waiting for non-empty file: $Path"
}

function New-TestCaCert {
    param([Parameter(Mandatory = $true)][string]$Subject)
    $rsa = [System.Security.Cryptography.RSA]::Create(2048)
    try {
        $req = [System.Security.Cryptography.X509Certificates.CertificateRequest]::new(
            $Subject,
            $rsa,
            [System.Security.Cryptography.HashAlgorithmName]::SHA256,
            [System.Security.Cryptography.RSASignaturePadding]::Pkcs1
        )
        $req.CertificateExtensions.Add(
            [System.Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($true, $false, 0, $true)
        )
        $req.CertificateExtensions.Add(
            [System.Security.Cryptography.X509Certificates.X509KeyUsageExtension]::new(
                [System.Security.Cryptography.X509Certificates.X509KeyUsageFlags]::KeyCertSign -bor
                [System.Security.Cryptography.X509Certificates.X509KeyUsageFlags]::DigitalSignature,
                $true
            )
        )
        $req.CertificateExtensions.Add(
            [System.Security.Cryptography.X509Certificates.X509SubjectKeyIdentifierExtension]::new($req.PublicKey, $false)
        )
        $now = [System.DateTimeOffset]::UtcNow
        $cert = $req.CreateSelfSigned($now.AddMinutes(-5), $now.AddHours(2))
        $pfx = $cert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Pfx)
        return [System.Security.Cryptography.X509Certificates.X509Certificate2]::new(
            $pfx,
            [string]$null,
            [System.Security.Cryptography.X509Certificates.X509KeyStorageFlags]::Exportable
        )
    } finally {
        $rsa.Dispose()
    }
}

function New-TestCodeSigningCert {
    param(
        [Parameter(Mandatory = $true)][string]$Subject,
        [System.Security.Cryptography.X509Certificates.X509Certificate2]$Issuer
    )
    $rsa = [System.Security.Cryptography.RSA]::Create(2048)
    try {
        $req = [System.Security.Cryptography.X509Certificates.CertificateRequest]::new(
            $Subject,
            $rsa,
            [System.Security.Cryptography.HashAlgorithmName]::SHA256,
            [System.Security.Cryptography.RSASignaturePadding]::Pkcs1
        )
        $req.CertificateExtensions.Add(
            [System.Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($false, $false, 0, $true)
        )
        $req.CertificateExtensions.Add(
            [System.Security.Cryptography.X509Certificates.X509KeyUsageExtension]::new(
                [System.Security.Cryptography.X509Certificates.X509KeyUsageFlags]::DigitalSignature,
                $true
            )
        )
        $eku = [System.Security.Cryptography.OidCollection]::new()
        [void]$eku.Add([System.Security.Cryptography.Oid]::new('1.3.6.1.5.5.7.3.3'))
        $req.CertificateExtensions.Add(
            [System.Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($eku, $true)
        )
        $now = [System.DateTimeOffset]::UtcNow
        if ($null -eq $Issuer) {
            $cert = $req.CreateSelfSigned($now.AddMinutes(-5), $now.AddHours(1))
        } else {
            $serial = [byte[]]::new(16)
            [System.Security.Cryptography.RandomNumberGenerator]::Fill($serial)
            $serial[0] = $serial[0] -band 0x7F
            if ($serial[0] -eq 0) { $serial[0] = 1 }
            $pubCert = $req.Create($Issuer, $now.AddMinutes(-5), $now.AddHours(1), $serial)
            $withKey = [System.Security.Cryptography.X509Certificates.RSACertificateExtensions]::CopyWithPrivateKey($pubCert, $rsa)
            $cert = $withKey
        }
        $pfx = $cert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Pfx)
        return [System.Security.Cryptography.X509Certificates.X509Certificate2]::new(
            $pfx,
            [string]$null,
            [System.Security.Cryptography.X509Certificates.X509KeyStorageFlags]::Exportable
        )
    } finally {
        $rsa.Dispose()
    }
}

$root = Join-Path $env:RUNNER_TEMP "PinPaste upgrade $([guid]::NewGuid())"
New-Item -ItemType Directory -Path $root | Out-Null
$installedRootThumbprints = [System.Collections.Generic.List[string]]::new()

try {
    $helperSrc = Join-Path $RepoRoot 'crates\pinpaste-platform\src\updates\windows_helper.rs'
    $helperExe = Join-Path $root 'pinpaste-update-helper.exe'
    $compileHelper = Invoke-BoundedProcess -FilePath 'rustc' -TimeoutMs 60000 -ArgumentList @(
        '--edition=2024',
        '--target', $RustTarget,
        '-C', 'opt-level=s',
        '-C', 'panic=abort',
        '-D', 'warnings',
        $helperSrc,
        '-o', $helperExe
    )
    if ($compileHelper.ExitCode -ne 0) {
        throw "Helper compilation failed:`n$($compileHelper.StdErr)"
    }

    # Probe representing the installed old version (holds a named mutex while alive, and records
    # rollback protocol variables when relaunched after a failed upgrade).
    $oldProbeSrc = Join-Path $root 'old_probe.rs'
    @'
use std::{env, ffi::c_void, fs, os::windows::ffi::OsStrExt, thread, time::{Duration, Instant}};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateMutexW(attrs: *const c_void, owner: i32, name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
}

fn acquire_single_instance() -> *mut c_void {
    let Ok(name) = env::var("PINPASTE_TEST_MUTEX") else {
        return std::ptr::null_mut();
    };
    let wide: Vec<u16> = std::ffi::OsStr::new(&name).encode_wide().chain(Some(0)).collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
    let err = unsafe { GetLastError() };
    if handle.is_null() || err == 183 {
        std::process::exit(99);
    }
    handle
}

fn main() {
    let _mutex = acquire_single_instance();
    let exe = env::current_exe().expect("current_exe");
    let dir = exe.parent().expect("exe parent");

    if env::var("PINPASTE_UPDATE_FAILED").as_deref() == Ok("1") {
        assert!(env::var_os("PINPASTE_UPDATE_READY").is_none(), "READY must not be set on rollback");
        assert!(env::var_os("PINPASTE_UPDATE_VERSION").is_none(), "UPDATE_VERSION must not be set on rollback");
        let failed_ver = env::var("PINPASTE_FAILED_VERSION").expect("PINPASTE_FAILED_VERSION required on rollback");
        assert!(!failed_ver.is_empty(), "PINPASTE_FAILED_VERSION must not be empty");
        fs::write(dir.join("pinpaste.rollback"), failed_ver).expect("write rollback marker");
        return;
    }

    if let Ok(live_marker) = env::var("PINPASTE_TEST_OLD_LIVE") {
        fs::write(live_marker, "alive").expect("write old live marker");
    }
    if let Ok(release_gate) = env::var("PINPASTE_TEST_RELEASE_GATE") {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if std::path::Path::new(&release_gate).exists() {
                // Stay alive briefly after helper init-ack to prove helper waits for process exit.
                thread::sleep(Duration::from_millis(350));
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        std::process::exit(98);
    }
}
'@ | Set-Content -LiteralPath $oldProbeSrc -Encoding UTF8

    $oldProbe = Join-Path $root 'old_probe.exe'
    $compileOld = Invoke-BoundedProcess -FilePath 'rustc' -TimeoutMs 60000 -ArgumentList @(
        '--edition=2024', '--target', $RustTarget, '-D', 'warnings', $oldProbeSrc, '-o', $oldProbe
    )
    if ($compileOld.ExitCode -ne 0) {
        throw "Old probe compilation failed:`n$($compileOld.StdErr)"
    }

    # Probe representing the candidate new version packaged into portable .zip and Inno Setup .exe.
    $newProbeSrc = Join-Path $root 'new_probe.rs'
    @'
use std::{
    env,
    ffi::c_void,
    fs::{self, OpenOptions},
    io::Write,
    os::windows::ffi::OsStrExt,
    path::Path,
    thread,
    time::Duration,
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateMutexW(attrs: *const c_void, owner: i32, name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
}

fn acquire_single_instance() -> *mut c_void {
    let Ok(name) = env::var("PINPASTE_TEST_MUTEX") else {
        return std::ptr::null_mut();
    };
    let wide: Vec<u16> = std::ffi::OsStr::new(&name).encode_wide().chain(Some(0)).collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
    let err = unsafe { GetLastError() };
    if handle.is_null() || err == 183 {
        std::process::exit(99);
    }
    handle
}

fn backup_present(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if s.starts_with(".pinpaste-work-") && entry.path().join("backup.exe").is_file() {
            return true;
        }
        if s.starts_with(".pinpaste-backup-") && entry.path().join("pinpaste.exe.bak").is_file() {
            return true;
        }
    }
    false
}

fn main() {
    let _mutex = acquire_single_instance();
    let exe = env::current_exe().expect("current_exe");
    let dir = exe.parent().expect("exe parent");

    assert!(env::var_os("PINPASTE_UPDATE_FAILED").is_none(), "UPDATE_FAILED must not leak into new process");
    assert!(env::var_os("PINPASTE_FAILED_VERSION").is_none(), "FAILED_VERSION must not leak into new process");

    let ready = env::var("PINPASTE_UPDATE_READY").expect("PINPASTE_UPDATE_READY missing");
    let version = env::var("PINPASTE_UPDATE_VERSION").expect("PINPASTE_UPDATE_VERSION missing");
    let ready_path = Path::new(&ready);
    assert!(ready_path.is_absolute(), "PINPASTE_UPDATE_READY must be absolute");
    assert!(!ready_path.exists(), "PINPASTE_UPDATE_READY must not exist before create_new");
    assert!(!version.is_empty() && !version.starts_with('v'), "PINPASTE_UPDATE_VERSION must be pure version");
    assert!(backup_present(dir), "backup must remain on disk until readiness ACK");

    let behavior = fs::read_to_string(dir.join("probe-mode.txt"))
        .unwrap_or_else(|_| "ok".into());
    match behavior.trim() {
        "ok" => {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(ready_path)
                .expect("create_new PINPASTE_UPDATE_READY");
            f.write_all(version.as_bytes()).expect("write pure version");
            f.sync_all().expect("sync READY");
            drop(f);
            fs::write(dir.join("pinpaste.started"), &version).expect("write started marker");
        }
        "crash" => {
            std::process::exit(1);
        }
        "wrong-version" => {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(ready_path)
                .expect("create_new PINPASTE_UPDATE_READY");
            f.write_all(b"0.0.0").expect("write mismatched version");
            f.sync_all().expect("sync READY");
        }
        "hang" => {
            thread::sleep(Duration::from_secs(15));
        }
        other => panic!("unknown probe behavior {other}"),
    }
}
'@ | Set-Content -LiteralPath $newProbeSrc -Encoding UTF8

    $newProbe = Join-Path $root 'probe.exe'
    $compileNew = Invoke-BoundedProcess -FilePath 'rustc' -TimeoutMs 60000 -ArgumentList @(
        '--edition=2024', '--target', $RustTarget, '-D', 'warnings', $newProbeSrc, '-o', $newProbe
    )
    if ($compileNew.ExitCode -ne 0) {
        throw "New probe compilation failed:`n$($compileNew.StdErr)"
    }

    $packages = Join-Path $root 'packages'
    & "$PSScriptRoot/package-windows.ps1" -Arch $Arch -BinaryPath $newProbe -OutDir $packages
    if ($LASTEXITCODE -ne 0) {
        throw 'Probe packaging failed'
    }

    $winSparkleManifest = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'windows\winsparkle.json') -Raw | ConvertFrom-Json
    $winSparkleDllSpec = $winSparkleManifest.dll.PSObject.Properties[$Arch].Value
    $expectedWinSparkleMachine = [System.Convert]::ToUInt16($winSparkleDllSpec.pe_machine, 16)

    # Verify the portable archive is not polluted with WinSparkle.dll or its license files.
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $portableZipArtifact = Get-ChildItem "$packages/*-portable.zip" | Select-Object -First 1
    if (-not $portableZipArtifact) {
        throw 'Missing packaged portable .zip artifact'
    }
    $portableZip = [System.IO.Compression.ZipFile]::OpenRead($portableZipArtifact.FullName)
    try {
        $leakedWinSparkle = @($portableZip.Entries | Where-Object { $_.FullName -match 'winsparkle' })
        if ($leakedWinSparkle.Count -gt 0) {
            $leakedList = ($leakedWinSparkle | ForEach-Object { $_.FullName }) -join ', '
            throw "Portable archive unexpectedly contains WinSparkle files: $leakedList"
        }
    } finally {
        $portableZip.Dispose()
    }

    $oldHash = (Get-FileHash -LiteralPath $oldProbe -Algorithm SHA256).Hash
    $newHash = (Get-FileHash -LiteralPath $newProbe -Algorithm SHA256).Hash

    function Invoke-UpgradeScenario {
        param(
            [Parameter(Mandatory = $true)][ValidateSet('portable', 'setup')][string]$Mode,
            [Parameter(Mandatory = $true)][string]$Behavior,
            [string]$OverridePackagePath = '',
            [int]$AckTimeoutMs = 15000
        )
        $caseId = "$([guid]::NewGuid().ToString('N'))"
        $live = Join-Path $root "old $Mode $Behavior $caseId"
        $stage = Join-Path $root "pinpaste-update-$caseId"
        $ctrl = Join-Path $root "ctrl $Mode $Behavior $caseId"
        New-Item -ItemType Directory -Path $live, $stage, $ctrl | Out-Null

        if ($Mode -eq 'setup') {
            New-Item -ItemType Directory -Path (Join-Path $live '.pinpaste-installed') | Out-Null
        }

        $targetExe = Join-Path $live 'pinpaste.exe'
        Copy-Item -LiteralPath $oldProbe -Destination $targetExe
        [System.IO.File]::WriteAllText((Join-Path $live 'probe-mode.txt'), $Behavior)

        if ([string]::IsNullOrWhiteSpace($OverridePackagePath)) {
            $artifact = Get-ChildItem "$packages/*-$Mode.*" | Where-Object Extension -in '.zip', '.exe' | Select-Object -First 1
            if (-not $artifact) {
                throw "Missing packaged artifact for $Mode"
            }
            $stagedPkg = Join-Path $stage $artifact.Name
            Copy-Item -LiteralPath $artifact.FullName -Destination $stagedPkg
        } else {
            $stagedPkg = Join-Path $stage (Split-Path -Leaf $OverridePackagePath)
            Copy-Item -LiteralPath $OverridePackagePath -Destination $stagedPkg
        }

        $mutexName = "Local\PinPasteUpdateProbe-$caseId"
        $oldLiveFile = Join-Path $ctrl 'old.live'
        $releaseGate = Join-Path $ctrl 'release.gate'
        $initAck = Join-Path $ctrl 'helper.ack'

        $oldPsi = [System.Diagnostics.ProcessStartInfo]::new($targetExe)
        $oldPsi.UseShellExecute = $false
        $oldPsi.WorkingDirectory = $live
        $oldPsi.Environment['PINPASTE_TEST_MUTEX'] = $mutexName
        $oldPsi.Environment['PINPASTE_TEST_OLD_LIVE'] = $oldLiveFile
        $oldPsi.Environment['PINPASTE_TEST_RELEASE_GATE'] = $releaseGate
        # Inject stale failure env vars into parent environment to verify helper strips them safely.
        $oldPsi.Environment['PINPASTE_UPDATE_FAILED'] = ''
        [void]$oldPsi.Environment.Remove('PINPASTE_UPDATE_FAILED')

        $oldProc = [System.Diagnostics.Process]::Start($oldPsi)
        [void](Wait-FileContent -Path $oldLiveFile -TimeoutMs 10000)

        $helperPsi = [System.Diagnostics.ProcessStartInfo]::new($helperExe)
        $helperPsi.UseShellExecute = $false
        $helperPsi.RedirectStandardError = $true
        $helperPsi.Environment['PINPASTE_TEST_MUTEX'] = $mutexName
        # Poison helper inherited environment with prior failure markers to prove they never leak into healthy child.
        $helperPsi.Environment['PINPASTE_UPDATE_FAILED'] = '1'
        $helperPsi.Environment['PINPASTE_FAILED_VERSION'] = '0.0.1'
        foreach ($arg in @(
            '--mode', $Mode,
            '--pid', "$($oldProc.Id)",
            '--target', $targetExe,
            '--version', $Version,
            '--stage-dir', $stage,
            '--init-ack', $initAck,
            '--ack-timeout-ms', "$AckTimeoutMs"
        )) {
            [void]$helperPsi.ArgumentList.Add($arg)
        }

        if ($Mode -eq 'portable' -and $Behavior -eq 'ok') {
            # Reproduce the desktop application's pre-extracted handoff.
            $work = Join-Path $live ".pinpaste-work-$caseId"
            New-Item -ItemType Directory -Path $work | Out-Null
            $candidate = Join-Path $work 'next.exe'
            $extract = Invoke-BoundedProcess -FilePath $helperExe -ArgumentList @('--extract-portable', $stagedPkg, $candidate)
            if ($extract.ExitCode -ne 0) { throw "Portable extraction failed $($extract.StdErr)" }
            foreach ($arg in @('--work-dir', $work, '--candidate', $candidate)) {
                [void]$helperPsi.ArgumentList.Add($arg)
            }
        } else {
            [void]$helperPsi.ArgumentList.Add('--package')
            [void]$helperPsi.ArgumentList.Add($stagedPkg)
        }
        $helperProc = [System.Diagnostics.Process]::Start($helperPsi)
        $helperErrTask = $helperProc.StandardError.ReadToEndAsync()

        $ackVal = Wait-FileContent -Path $initAck -TimeoutMs 15000
        if ($ackVal -ne 'ok') {
            throw "Unexpected helper init-ack content: $ackVal"
        }
        if ($oldProc.HasExited) {
            throw 'Old probe exited before helper init-ack check completed'
        }

        # Release old process and let helper wait for actual termination + handle release.
        [System.IO.File]::WriteAllText($releaseGate, 'quit')
        if (-not $oldProc.WaitForExit(15000)) {
            try { $oldProc.Kill($true) } catch {}
            throw 'Old probe failed to exit after release gate'
        }
        if ($oldProc.ExitCode -ne 0) {
            throw "Old probe exited with unexpected code $($oldProc.ExitCode)"
        }

        if (-not $helperProc.WaitForExit(90000)) {
            try { $helperProc.Kill($true) } catch {}
            throw "Update helper timed out in scenario $Mode / $Behavior"
        }
        $helperProc.WaitForExit()
        $helperErr = $helperErrTask.GetAwaiter().GetResult()

        $leftoverDirs = @(Get-ChildItem -LiteralPath $live -Force | Where-Object {
            $_.Name -like '.pinpaste-work-*' -or $_.Name -like '.pinpaste-backup-*' -or $_.Name -like '.pinpaste-restore-*'
        })

        if ($Behavior -eq 'ok') {
            if ($helperProc.ExitCode -ne 0) {
                throw "$Mode healthy upgrade failed (exit $($helperProc.ExitCode)): $helperErr"
            }
            $startedVer = Wait-FileContent -Path (Join-Path $live 'pinpaste.started') -TimeoutMs 10000
            if ($startedVer -ne $Version) {
                throw "$Mode started version mismatch: expected $Version, got $startedVer"
            }
            if ((Test-Path -LiteralPath $stage) -or $leftoverDirs.Count -gt 0) {
                throw "$Mode staging or backup directory was not cleaned after ACK"
            }
            $actualHash = (Get-FileHash -LiteralPath $targetExe -Algorithm SHA256).Hash
            if ($actualHash -ne $newHash) {
                throw "$Mode target binary hash did not match new probe"
            }
            if ((Test-Path -LiteralPath (Join-Path $live '.pinpaste-installed')) -ne ($Mode -eq 'setup')) {
                throw "$Mode .pinpaste-installed marker invariant violated"
            }
            $winSparkleDllPath = Join-Path $live 'WinSparkle.dll'
            if ($Mode -eq 'setup') {
                if (-not (Test-Path -LiteralPath $winSparkleDllPath)) {
                    throw "Inno Setup install did not place WinSparkle.dll beside pinpaste.exe"
                }
                $dllHash = (Get-FileHash -LiteralPath $winSparkleDllPath -Algorithm SHA256).Hash.ToLowerInvariant()
                if ($dllHash -ne $winSparkleDllSpec.sha256.ToLowerInvariant()) {
                    throw "Installed WinSparkle.dll SHA-256 mismatch for ${Arch}: expected $($winSparkleDllSpec.sha256), got $dllHash"
                }
                $dllBytes = [System.IO.File]::ReadAllBytes($winSparkleDllPath)
                $dllPeOffset = [System.BitConverter]::ToInt32($dllBytes, 0x3C)
                $dllMachine = [System.BitConverter]::ToUInt16($dllBytes, $dllPeOffset + 4)
                if ($dllMachine -ne $expectedWinSparkleMachine) {
                    throw "Installed WinSparkle.dll PE machine mismatch for ${Arch}: expected $('0x{0:X4}' -f $expectedWinSparkleMachine), got $('0x{0:X4}' -f $dllMachine)"
                }
                if ([Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture.ToString() -eq $Arch) {
                    $module = [Runtime.InteropServices.NativeLibrary]::Load($winSparkleDllPath)
                    try {
                        $bridge = Get-Content -Raw -LiteralPath (Join-Path $RepoRoot 'crates/pinpaste-platform/src/updates/winsparkle.rs')
                        $symbols = [regex]::Matches($bridge, 'b"(win_sparkle_[a-z_]+)"')
                        if ($symbols.Count -lt 9) { throw 'WinSparkle API coverage missing' }
                        foreach ($symbol in $symbols) {
                            [void][Runtime.InteropServices.NativeLibrary]::GetExport($module, $symbol.Groups[1].Value)
                        }
                    } finally {
                        [Runtime.InteropServices.NativeLibrary]::Free($module)
                    }
                }
                foreach ($lic in @($winSparkleManifest.licenses)) {
                    $licPath = Join-Path $live $lic.filename
                    if (-not (Test-Path -LiteralPath $licPath)) {
                        throw "Inno Setup install missing WinSparkle license file: $($lic.filename)"
                    }
                    $licHash = (Get-FileHash -LiteralPath $licPath -Algorithm SHA256).Hash.ToLowerInvariant()
                    if ($licHash -ne $lic.sha256.ToLowerInvariant()) {
                        throw "Installed $($lic.filename) SHA-256 mismatch: expected $($lic.sha256), got $licHash"
                    }
                }
            } else {
                if (Test-Path -LiteralPath $winSparkleDllPath) {
                    throw 'Portable upgrade unexpectedly placed WinSparkle.dll in app directory'
                }
                foreach ($lic in @($winSparkleManifest.licenses)) {
                    if (Test-Path -LiteralPath (Join-Path $live $lic.filename)) {
                        throw "Portable upgrade unexpectedly placed $($lic.filename) in app directory"
                    }
                }
            }
            Write-Host "Verified $Mode healthy replacement, READY ACK, and cleanup"
        } else {
            if ($helperProc.ExitCode -ne 2) {
                throw "$Mode rollback scenario '$Behavior' expected exit code 2, got $($helperProc.ExitCode): $helperErr"
            }
            $rolledBackVer = Wait-FileContent -Path (Join-Path $live 'pinpaste.rollback') -TimeoutMs 15000
            if ($rolledBackVer -ne $Version) {
                throw "$Mode rollback failed-version mismatch: expected $Version, got $rolledBackVer"
            }
            if (Test-Path -LiteralPath (Join-Path $live 'pinpaste.started')) {
                throw "$Mode rollback scenario '$Behavior' unexpectedly marked healthy start"
            }
            if ((Test-Path -LiteralPath $stage) -or $leftoverDirs.Count -gt 0) {
                throw "$Mode rollback did not clean up staging/backup after verified restore"
            }
            $actualHash = (Get-FileHash -LiteralPath $targetExe -Algorithm SHA256).Hash
            if ($actualHash -ne $oldHash) {
                throw "$Mode rollback did not restore original executable bytes"
            }
            if ((Test-Path -LiteralPath (Join-Path $live '.pinpaste-installed')) -ne ($Mode -eq 'setup')) {
                throw "$Mode .pinpaste-installed marker invariant violated after rollback"
            }
            Write-Host "Verified $Mode rollback and relaunch for failure mode '$Behavior'"
        }
    }

    foreach ($mode in 'portable', 'setup') {
        Invoke-UpgradeScenario -Mode $mode -Behavior 'ok' -AckTimeoutMs 15000
        Invoke-UpgradeScenario -Mode $mode -Behavior 'crash' -AckTimeoutMs 10000
        Invoke-UpgradeScenario -Mode $mode -Behavior 'hang' -AckTimeoutMs 1500
    }
    Invoke-UpgradeScenario -Mode 'portable' -Behavior 'wrong-version' -AckTimeoutMs 10000

    # Exercise Inno Setup failure rollback using a failing installer executable stub.
    $badSetupSrc = Join-Path $root 'bad_setup.rs'
    'fn main() { std::process::exit(1); }' | Set-Content -LiteralPath $badSetupSrc -Encoding UTF8
    $badSetupExe = Join-Path $root 'PinPaste-bad-setup.exe'
    $compileBadSetup = Invoke-BoundedProcess -FilePath 'rustc' -TimeoutMs 60000 -ArgumentList @(
        '--edition=2024', '--target', $RustTarget, $badSetupSrc, '-o', $badSetupExe
    )
    if ($compileBadSetup.ExitCode -ne 0) {
        throw "Bad setup stub compilation failed:`n$($compileBadSetup.StdErr)"
    }
    Invoke-UpgradeScenario -Mode 'setup' -Behavior 'installer-exit-1' -OverridePackagePath $badSetupExe -AckTimeoutMs 10000

    # Exercise Authenticode publisher consistency (same publisher across key renewal, downgrade to
    # unsigned, different trusted publisher, and untrusted certificate spoofing the same Subject DN).
    $authDir = Join-Path $root 'authenticode'
    New-Item -ItemType Directory -Path $authDir | Out-Null

    $rootA = New-TestCaCert -Subject 'CN=PinPaste CI Test Root A, O=PinPaste CI'
    $rootB = New-TestCaCert -Subject 'CN=PinPaste CI Test Root B, O=Other CI'
    $leafA1 = New-TestCodeSigningCert -Subject 'CN=PinPaste Contributors, O=PinPaste' -Issuer $rootA
    $leafA2 = New-TestCodeSigningCert -Subject 'CN=PinPaste Contributors, O=PinPaste' -Issuer $rootA
    $leafB = New-TestCodeSigningCert -Subject 'CN=Other Publisher, O=Other' -Issuer $rootB
    $untrustedSameSubject = New-TestCodeSigningCert -Subject 'CN=PinPaste Contributors, O=PinPaste'

    $rootStore = [System.Security.Cryptography.X509Certificates.X509Store]::new(
        [System.Security.Cryptography.X509Certificates.StoreName]::Root,
        [System.Security.Cryptography.X509Certificates.StoreLocation]::LocalMachine
    )
    $rootStore.Open([System.Security.Cryptography.X509Certificates.OpenFlags]::ReadWrite)
    try {
        $rootStore.Add($rootA)
        $installedRootThumbprints.Add($rootA.Thumbprint)
        $rootStore.Add($rootB)
        $installedRootThumbprints.Add($rootB.Thumbprint)
    } finally {
        $rootStore.Close()
    }

    $binA1 = Join-Path $authDir 'live-a1.exe'
    $binA2 = Join-Path $authDir 'cand-a2.exe'
    $binUnsigned = Join-Path $authDir 'cand-unsigned.exe'
    $binB = Join-Path $authDir 'cand-b.exe'
    $binUntrusted = Join-Path $authDir 'cand-untrusted.exe'
    foreach ($dst in $binA1, $binA2, $binUnsigned, $binB, $binUntrusted) {
        Copy-Item -LiteralPath $newProbe -Destination $dst
    }

    foreach ($pair in @(
        @{ Path = $binA1; Cert = $leafA1 },
        @{ Path = $binA2; Cert = $leafA2 },
        @{ Path = $binB; Cert = $leafB },
        @{ Path = $binUntrusted; Cert = $untrustedSameSubject }
    )) {
        $sig = Set-AuthenticodeSignature -LiteralPath $pair.Path -Certificate $pair.Cert -HashAlgorithm SHA256
        if ($sig.Status -notin @('Valid', 'UnknownError')) {
            if ($pair.Path -ne $binUntrusted -and $sig.Status -ne 'Valid') {
                throw "Set-AuthenticodeSignature failed for $($pair.Path): $($sig.Status) $($sig.StatusMessage)"
            }
        }
    }

    $samePub = Invoke-BoundedProcess -FilePath $helperExe -TimeoutMs 15000 -ArgumentList @(
        '--verify-publisher', $binA1, $binA2
    )
    if ($samePub.ExitCode -ne 0) {
        throw "Same-publisher renewed certificate check unexpectedly failed: $($samePub.StdErr)"
    }

    # Verify Inno Setup's 32-bit (0x014C) setup.exe bootstrapper stub passes --verify-installer-publisher
    # when signed by the same publisher, while --verify-publisher strictly rejects 0x014C as an app binary.
    $setupArtifact = Get-ChildItem "$packages/*-setup.exe" | Select-Object -First 1
    $signedSetupA2 = Join-Path $authDir 'setup-a2.exe'
    Copy-Item -LiteralPath $setupArtifact.FullName -Destination $signedSetupA2
    $setupSig = Set-AuthenticodeSignature -LiteralPath $signedSetupA2 -Certificate $leafA2 -HashAlgorithm SHA256
    if ($setupSig.Status -ne 'Valid') {
        throw "Set-AuthenticodeSignature failed for Inno Setup artifact: $($setupSig.Status)"
    }
    $installerPubOk = Invoke-BoundedProcess -FilePath $helperExe -TimeoutMs 15000 -ArgumentList @(
        '--verify-installer-publisher', $binA1, $signedSetupA2
    )
    if ($installerPubOk.ExitCode -ne 0) {
        throw "Signed Inno Setup 0x014C bootstrapper check unexpectedly failed: $($installerPubOk.StdErr)"
    }
    $appRejects32BitStub = Invoke-BoundedProcess -FilePath $helperExe -TimeoutMs 15000 -ArgumentList @(
        '--verify-publisher', $binA1, $signedSetupA2
    )
    if ($appRejects32BitStub.ExitCode -eq 0) {
        throw 'App binary publisher check failed to reject 0x014C 32-bit stub'
    }

    $upFromUnsigned = Invoke-BoundedProcess -FilePath $helperExe -TimeoutMs 15000 -ArgumentList @(
        '--verify-publisher', $binUnsigned, $binA2
    )
    if ($upFromUnsigned.ExitCode -ne 0) {
        throw "Unsigned -> trusted signed upgrade check unexpectedly failed: $($upFromUnsigned.StdErr)"
    }

    foreach ($rejected in @(
        @{ Label = 'signed -> unsigned downgrade'; Candidate = $binUnsigned },
        @{ Label = 'signed -> different trusted publisher'; Candidate = $binB },
        @{ Label = 'signed -> untrusted spoofed subject'; Candidate = $binUntrusted }
    )) {
        $res = Invoke-BoundedProcess -FilePath $helperExe -TimeoutMs 15000 -ArgumentList @(
            '--verify-publisher', $binA1, $rejected.Candidate
        )
        if ($res.ExitCode -eq 0) {
            throw "Authenticode check failed to reject $($rejected.Label)"
        }
    }

    Write-Host 'Verified Authenticode publisher consistency across renewal, downgrade, mismatch, and untrusted root'
} finally {
    if ($installedRootThumbprints.Count -gt 0) {
        try {
            $cleanupStore = [System.Security.Cryptography.X509Certificates.X509Store]::new(
                [System.Security.Cryptography.X509Certificates.StoreName]::Root,
                [System.Security.Cryptography.X509Certificates.StoreLocation]::LocalMachine
            )
            $cleanupStore.Open([System.Security.Cryptography.X509Certificates.OpenFlags]::ReadWrite)
            try {
                foreach ($tp in $installedRootThumbprints) {
                    $found = $cleanupStore.Certificates.Find(
                        [System.Security.Cryptography.X509Certificates.X509FindType]::FindByThumbprint,
                        $tp,
                        $false
                    )
                    foreach ($c in $found) {
                        $cleanupStore.Remove($c)
                    }
                }
            } finally {
                $cleanupStore.Close()
            }
        } catch {
            Write-Warning "Failed to clean up test root certificate: $_"
        }
    }
    if (Test-Path -LiteralPath $root) {
        Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
    }
}
