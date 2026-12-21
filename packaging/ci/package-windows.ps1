#Requires -Version 5.1
<#
.SYNOPSIS
    Build and package PinPaste for Windows (x64 and arm64 only): portable .zip and Inno Setup .exe.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('x64', 'arm64')]
    [string]$Arch,

    [string]$RustTarget = '',

    [string]$OutDir = '',

    [ValidateSet('true', 'false')]
    [string]$Locked = 'true',

    [string]$BinaryPath = '',

    [string]$WinSparkleZipPath = '',

    [switch]$SkipInstaller
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = (Resolve-Path (Join-Path $ScriptDir '..\..')).Path

switch ($Arch) {
    'x64' {
        $DefaultTarget = 'x86_64-pc-windows-msvc'
        $ExpectedPeMachine = 0x8664
    }
    'arm64' {
        $DefaultTarget = 'aarch64-pc-windows-msvc'
        $ExpectedPeMachine = 0xAA64
    }
}

if ([string]::IsNullOrWhiteSpace($RustTarget)) {
    $RustTarget = $DefaultTarget
}
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RepoRoot "dist\windows-$Arch"
}

$PythonCmd = Get-Command python -ErrorAction SilentlyContinue
if (-not $PythonCmd) {
    $PythonCmd = Get-Command python3 -ErrorAction SilentlyContinue
}
if (-not $PythonCmd) {
    throw 'python or python3 is required to read workspace metadata.'
}

$Version = (& $PythonCmd.Source (Join-Path $ScriptDir 'read-metadata.py') --field version).Trim()
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($Version)) {
    throw 'Failed to resolve workspace version from Cargo.toml.'
}

function Resolve-FxcPath {
    param([string]$TargetArch)
    if ($env:GPUI_FXC_PATH -and (Test-Path -LiteralPath $env:GPUI_FXC_PATH)) {
        return $env:GPUI_FXC_PATH
    }
    $KitsBin = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    if (-not (Test-Path -LiteralPath $KitsBin)) {
        return $null
    }
    $PreferredSubdirs = if ($TargetArch -eq 'arm64') {
        @('arm64', 'x64', 'x86')
    } else {
        @('x64', 'x86')
    }
    $SdkVersions = Get-ChildItem -LiteralPath $KitsBin -Directory |
        Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
        Sort-Object { [version]$_.Name } -Descending
    foreach ($SdkDir in $SdkVersions) {
        foreach ($Sub in $PreferredSubdirs) {
            $Candidate = Join-Path $SdkDir.FullName "$Sub\fxc.exe"
            if (Test-Path -LiteralPath $Candidate) {
                return $Candidate
            }
        }
    }
    return $null
}

function Assert-PeArchitecture {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][uint16]$ExpectedMachine,
        [Parameter(Mandatory = $true)][string]$ArchLabel
    )
    $Bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($Bytes.Length -lt 64 -or $Bytes[0] -ne 0x4D -or $Bytes[1] -ne 0x5A) {
        throw "Invalid PE binary (missing MZ header): $Path"
    }
    $PeOffset = [System.BitConverter]::ToInt32($Bytes, 0x3C)
    if ($PeOffset -lt 0 -or ($PeOffset + 6) -gt $Bytes.Length) {
        throw "Corrupt PE header offset in $Path"
    }
    if ($Bytes[$PeOffset] -ne 0x50 -or $Bytes[$PeOffset + 1] -ne 0x45 -or $Bytes[$PeOffset + 2] -ne 0 -or $Bytes[$PeOffset + 3] -ne 0) {
        throw "Missing PE\\0\\0 signature in $Path"
    }
    $Machine = [System.BitConverter]::ToUInt16($Bytes, $PeOffset + 4)
    if ($Machine -ne $ExpectedMachine) {
        $ActualHex = ('0x{0:X4}' -f $Machine)
        $ExpectedHex = ('0x{0:X4}' -f $ExpectedMachine)
        throw "PE machine mismatch for ${ArchLabel}: expected $ExpectedHex, found $ActualHex in $Path"
    }
}

function Assert-FileSha256 {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$ExpectedSha256,
        [Parameter(Mandatory = $true)][string]$Label
    )
    $Actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    $Expected = $ExpectedSha256.ToLowerInvariant()
    if ($Actual -ne $Expected) {
        throw "SHA-256 mismatch for ${Label} ($Path): expected $Expected, got $Actual"
    }
}

function Resolve-WinSparkleArchive {
    param(
        [Parameter(Mandatory = $true)]$Manifest,
        [Parameter(Mandatory = $true)][string]$RepoRootPath,
        [string]$OverrideZipPath = ''
    )
    $ExplicitPath = $OverrideZipPath
    if ([string]::IsNullOrWhiteSpace($ExplicitPath) -and -not [string]::IsNullOrWhiteSpace($env:PINPASTE_WINSPARKLE_ZIP)) {
        $ExplicitPath = $env:PINPASTE_WINSPARKLE_ZIP
    }
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        $Resolved = (Resolve-Path -LiteralPath $ExplicitPath).Path
        Assert-FileSha256 -Path $Resolved -ExpectedSha256 $Manifest.sha256 -Label $Manifest.archive
        return $Resolved
    }

    $CacheDir = Join-Path $RepoRootPath 'target\winsparkle'
    New-Item -ItemType Directory -Force -Path $CacheDir | Out-Null
    $CachePath = Join-Path $CacheDir $Manifest.archive
    if (Test-Path -LiteralPath $CachePath) {
        $ExistingHash = (Get-FileHash -LiteralPath $CachePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($ExistingHash -eq $Manifest.sha256.ToLowerInvariant()) {
            return $CachePath
        }
        Write-Warning "Cached WinSparkle archive hash mismatch ($ExistingHash); re-downloading $($Manifest.archive)."
        Remove-Item -LiteralPath $CachePath -Force
    }

    $TempPath = Join-Path $CacheDir ("$($Manifest.archive)." + [System.Guid]::NewGuid().ToString('N') + '.tmp')
    try {
        $CurlExe = Get-Command curl.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($CurlExe) {
            & $CurlExe.Source --fail --silent --show-error --location --retry 3 --retry-delay 2 --connect-timeout 30 --max-time 120 --output $TempPath $Manifest.url
            if ($LASTEXITCODE -ne 0) {
                throw "curl.exe failed to download $($Manifest.url) with exit code $LASTEXITCODE"
            }
        } else {
            if ([System.Enum]::IsDefined([System.Net.SecurityProtocolType], 'Tls12')) {
                [System.Net.ServicePointManager]::SecurityProtocol = [System.Net.ServicePointManager]::SecurityProtocol -bor [System.Net.SecurityProtocolType]::Tls12
            }
            $PrevProgress = $ProgressPreference
            $ProgressPreference = 'SilentlyContinue'
            try {
                $Downloaded = $false
                for ($Attempt = 1; $Attempt -le 3; $Attempt++) {
                    try {
                        Invoke-WebRequest -Uri $Manifest.url -OutFile $TempPath -TimeoutSec 120 -UseBasicParsing
                        $Downloaded = $true
                        break
                    } catch {
                        if ($Attempt -eq 3) { throw }
                        Start-Sleep -Seconds 2
                    }
                }
                if (-not $Downloaded) {
                    throw "Failed to download $($Manifest.url)"
                }
            } finally {
                $ProgressPreference = $PrevProgress
            }
        }

        Assert-FileSha256 -Path $TempPath -ExpectedSha256 $Manifest.sha256 -Label $Manifest.archive
        Move-Item -LiteralPath $TempPath -Destination $CachePath -Force
    } finally {
        if (Test-Path -LiteralPath $TempPath) {
            Remove-Item -LiteralPath $TempPath -Force -ErrorAction SilentlyContinue
        }
    }
    return $CachePath
}

function Expand-ZipEntryToFile {
    param(
        [Parameter(Mandatory = $true)][System.IO.Compression.ZipArchive]$ZipArchive,
        [Parameter(Mandatory = $true)][string]$EntryName,
        [Parameter(Mandatory = $true)][string]$DestinationPath
    )
    $Entry = $ZipArchive.GetEntry($EntryName)
    if ($null -eq $Entry) {
        throw "Required entry '$EntryName' not found in WinSparkle SDK archive."
    }
    $InStream = $Entry.Open()
    try {
        $OutStream = [System.IO.File]::Open($DestinationPath, [System.IO.FileMode]::Create, [System.IO.FileAccess]::Write)
        try {
            $InStream.CopyTo($OutStream)
        } finally {
            $OutStream.Dispose()
        }
    } finally {
        $InStream.Dispose()
    }
}

function Stage-WinSparkleForInstaller {
    param(
        [Parameter(Mandatory = $true)][string]$ManifestPath,
        [Parameter(Mandatory = $true)][string]$TargetArch,
        [Parameter(Mandatory = $true)][uint16]$ExpectedMachine,
        [Parameter(Mandatory = $true)][string]$RepoRootPath,
        [Parameter(Mandatory = $true)][string]$DestinationDir,
        [string]$OverrideZipPath = ''
    )
    $Manifest = Get-Content -LiteralPath $ManifestPath -Raw | ConvertFrom-Json
    $DllProp = $Manifest.dll.PSObject.Properties[$TargetArch]
    if ($null -eq $DllProp) {
        throw "WinSparkle manifest does not define architecture '$TargetArch'."
    }
    $DllSpec = $DllProp.Value
    $ManifestMachine = [System.Convert]::ToUInt16($DllSpec.pe_machine, 16)
    if ($ManifestMachine -ne $ExpectedMachine) {
        throw "WinSparkle manifest PE machine ($($DllSpec.pe_machine)) does not match expected architecture $TargetArch."
    }

    $ArchivePath = Resolve-WinSparkleArchive -Manifest $Manifest -RepoRootPath $RepoRootPath -OverrideZipPath $OverrideZipPath
    New-Item -ItemType Directory -Force -Path $DestinationDir | Out-Null

    $Archive = [System.IO.Compression.ZipFile]::OpenRead($ArchivePath)
    try {
        $DllDest = Join-Path $DestinationDir 'WinSparkle.dll'
        Expand-ZipEntryToFile -ZipArchive $Archive -EntryName $DllSpec.entry -DestinationPath $DllDest
        Assert-FileSha256 -Path $DllDest -ExpectedSha256 $DllSpec.sha256 -Label "WinSparkle.dll ($TargetArch)"
        Assert-PeArchitecture -Path $DllDest -ExpectedMachine $ExpectedMachine -ArchLabel "WinSparkle.dll ($TargetArch)"

        foreach ($Lic in @($Manifest.licenses)) {
            $LicDest = Join-Path $DestinationDir $Lic.filename
            Expand-ZipEntryToFile -ZipArchive $Archive -EntryName $Lic.entry -DestinationPath $LicDest
            Assert-FileSha256 -Path $LicDest -ExpectedSha256 $Lic.sha256 -Label $Lic.filename
        }
    } finally {
        $Archive.Dispose()
    }
    Write-Host "Staged WinSparkle $($Manifest.version) ($TargetArch) for Inno Setup installer only."
}

function Convert-PngToIco {
    param(
        [Parameter(Mandatory = $true)][string]$PngPath,
        [Parameter(Mandatory = $true)][string]$IcoPath
    )
    Add-Type -AssemblyName System.Drawing
    $Sizes = @(16, 24, 32, 48, 64, 128, 256)
    $Frames = New-Object System.Collections.Generic.List[byte[]]
    $SrcBitmap = [System.Drawing.Bitmap]::new($PngPath)
    try {
        foreach ($Sz in $Sizes) {
            $Bmp = New-Object System.Drawing.Bitmap($Sz, $Sz, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
            $Gfx = [System.Drawing.Graphics]::FromImage($Bmp)
            try {
                $Gfx.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                $Gfx.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
                $Gfx.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
                $Gfx.Clear([System.Drawing.Color]::Transparent)
                $Gfx.DrawImage($SrcBitmap, 0, 0, $Sz, $Sz)
            } finally {
                $Gfx.Dispose()
            }
            $Ms = New-Object System.IO.MemoryStream
            try {
                $Bmp.Save($Ms, [System.Drawing.Imaging.ImageFormat]::Png)
                $Frames.Add($Ms.ToArray())
            } finally {
                $Ms.Dispose()
                $Bmp.Dispose()
            }
        }
    } finally {
        $SrcBitmap.Dispose()
    }

    $OutStream = [System.IO.File]::Open($IcoPath, [System.IO.FileMode]::Create, [System.IO.FileAccess]::Write)
    $Writer = New-Object System.IO.BinaryWriter($OutStream)
    try {
        $Writer.Write([uint16]0)
        $Writer.Write([uint16]1)
        $Writer.Write([uint16]$Sizes.Count)
        $Offset = 6 + (16 * $Sizes.Count)
        for ($i = 0; $i -lt $Sizes.Count; $i++) {
            $DimByte = if ($Sizes[$i] -ge 256) { [byte]0 } else { [byte]$Sizes[$i] }
            $FrameBytes = $Frames[$i]
            $Writer.Write($DimByte)
            $Writer.Write($DimByte)
            $Writer.Write([byte]0)
            $Writer.Write([byte]0)
            $Writer.Write([uint16]1)
            $Writer.Write([uint16]32)
            $Writer.Write([uint32]$FrameBytes.Length)
            $Writer.Write([uint32]$Offset)
            $Offset += $FrameBytes.Length
        }
        foreach ($FrameBytes in $Frames) {
            $Writer.Write($FrameBytes)
        }
    } finally {
        $Writer.Dispose()
        $OutStream.Dispose()
    }
}

function Write-Sha256File {
    param([Parameter(Mandatory = $true)][string]$ArtifactPath)
    $Hash = (Get-FileHash -LiteralPath $ArtifactPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $Name = Split-Path -Leaf $ArtifactPath
    $Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText("$ArtifactPath.sha256", "$Hash  $Name`n", $Utf8NoBom)
}

function Find-IsccPath {
    $Cmd = Get-Command iscc.exe -ErrorAction SilentlyContinue
    if ($Cmd) {
        return $Cmd.Source
    }
    $Candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    )
    foreach ($Path in $Candidates) {
        if ($Path -and (Test-Path -LiteralPath $Path)) {
            return $Path
        }
    }
    throw 'Inno Setup 6 compiler (ISCC.exe) not found on Windows runner.'
}

if ([string]::IsNullOrWhiteSpace($BinaryPath)) {
    $Fxc = Resolve-FxcPath -TargetArch $Arch
    if ($Fxc) {
        $env:GPUI_FXC_PATH = $Fxc
        Write-Host "Using GPUI_FXC_PATH=$Fxc"
    }
    $CargoArgs = @('build', '--release', '-p', 'pinpaste', '--target', $RustTarget)
    if ($Locked -eq 'true') {
        $CargoArgs += '--locked'
    }
    Push-Location $RepoRoot
    try {
        & cargo @CargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
    $ExeSource = Join-Path $RepoRoot "target\$RustTarget\release\pinpaste.exe"
} else {
    $ExeSource = (Resolve-Path -LiteralPath $BinaryPath).Path
}

if (-not (Test-Path -LiteralPath $ExeSource)) {
    throw "Compiled Windows executable not found at $ExeSource"
}

Assert-PeArchitecture -Path $ExeSource -ExpectedMachine $ExpectedPeMachine -ArchLabel $Arch

$WorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("pinpaste-win-$Arch-" + [System.Guid]::NewGuid().ToString('N'))
$StageDir = Join-Path $WorkDir 'stage'
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

try {
    Copy-Item -LiteralPath $ExeSource -Destination (Join-Path $StageDir 'pinpaste.exe') -Force
    & $PythonCmd.Source (Join-Path $ScriptDir 'stage-readme.py') $StageDir
    if ($LASTEXITCODE -ne 0) { throw 'Failed to stage README files and images.' }
    $FontLicense = Join-Path $RepoRoot 'assets\fonts\LICENSE-OFL.txt'
    if (Test-Path -LiteralPath $FontLicense) {
        Copy-Item -LiteralPath $FontLicense -Destination (Join-Path $StageDir 'LICENSE-OFL.txt') -Force
    }

    $RepoIco = Join-Path $RepoRoot 'assets\icons\pinpaste.ico'
    $MasterPng = Join-Path $RepoRoot 'assets\icons\pinpaste.png'
    if (Test-Path -LiteralPath $RepoIco) {
        $SetupIconPath = $RepoIco
    } else {
        $SetupIconPath = Join-Path $WorkDir 'pinpaste.ico'
        Convert-PngToIco -PngPath $MasterPng -IcoPath $SetupIconPath
    }

    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    $ResolvedOutDir = (Resolve-Path -LiteralPath $OutDir).Path

    # 1. Portable .zip archive (must never include WinSparkle.dll or WinSparkle licenses)
    $ZipPath = Join-Path $ResolvedOutDir "PinPaste-$Version-windows-$Arch-portable.zip"
    if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath }
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $UnexpectedWinSparkle = @(Get-ChildItem -LiteralPath $StageDir -Recurse -File | Where-Object { $_.Name -match 'winsparkle' })
    if ($UnexpectedWinSparkle.Count -gt 0) {
        $UnexpectedList = ($UnexpectedWinSparkle | ForEach-Object { $_.FullName }) -join ', '
        throw "Portable staging directory unexpectedly contains WinSparkle files: $UnexpectedList"
    }
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $StageDir,
        $ZipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $false
    )
    Write-Sha256File -ArtifactPath $ZipPath

    # 2. Inno Setup installer (.exe) - includes arch-matched WinSparkle.dll and its licenses beside pinpaste.exe
    if (-not $SkipInstaller) {
        $WinSparkleManifestPath = Join-Path $ScriptDir 'windows\winsparkle.json'
        $WinSparkleStageDir = Join-Path $WorkDir 'winsparkle'
        Stage-WinSparkleForInstaller `
            -ManifestPath $WinSparkleManifestPath `
            -TargetArch $Arch `
            -ExpectedMachine $ExpectedPeMachine `
            -RepoRootPath $RepoRoot `
            -DestinationDir $WinSparkleStageDir `
            -OverrideZipPath $WinSparkleZipPath

        $Iscc = Find-IsccPath
        $IssPath = Join-Path $ScriptDir 'windows\pinpaste.iss'
        & $Iscc `
            "/DPinPasteVersion=$Version" `
            "/DPinPasteArch=$Arch" `
            "/DPinPasteStageDir=$StageDir" `
            "/DPinPasteOutDir=$ResolvedOutDir" `
            "/DPinPasteIconFile=$SetupIconPath" `
            "/DPinPasteWinSparkleDir=$WinSparkleStageDir" `
            $IssPath
        if ($LASTEXITCODE -ne 0) {
            throw "ISCC.exe failed with exit code $LASTEXITCODE"
        }
        $SetupExe = Join-Path $ResolvedOutDir "PinPaste-$Version-windows-$Arch-setup.exe"
        if (-not (Test-Path -LiteralPath $SetupExe)) {
            throw "Expected installer was not produced at $SetupExe"
        }
        Write-Sha256File -ArtifactPath $SetupExe
    }

    Write-Host "Packaged Windows ($Arch) artifacts in ${ResolvedOutDir}:"
    Get-ChildItem -LiteralPath $ResolvedOutDir | Format-Table Name, Length -AutoSize
} finally {
    if (Test-Path -LiteralPath $WorkDir) {
        Remove-Item -LiteralPath $WorkDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
