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
        [Parameter(Mandatory = $true)][string]$ExePath,
        [Parameter(Mandatory = $true)][uint16]$ExpectedMachine,
        [Parameter(Mandatory = $true)][string]$ArchLabel
    )
    $Bytes = [System.IO.File]::ReadAllBytes($ExePath)
    if ($Bytes.Length -lt 64 -or $Bytes[0] -ne 0x4D -or $Bytes[1] -ne 0x5A) {
        throw "Invalid PE executable (missing MZ header): $ExePath"
    }
    $PeOffset = [System.BitConverter]::ToInt32($Bytes, 0x3C)
    if ($PeOffset -lt 0 -or ($PeOffset + 6) -gt $Bytes.Length) {
        throw "Corrupt PE header offset in $ExePath"
    }
    if ($Bytes[$PeOffset] -ne 0x50 -or $Bytes[$PeOffset + 1] -ne 0x45 -or $Bytes[$PeOffset + 2] -ne 0 -or $Bytes[$PeOffset + 3] -ne 0) {
        throw "Missing PE\\0\\0 signature in $ExePath"
    }
    $Machine = [System.BitConverter]::ToUInt16($Bytes, $PeOffset + 4)
    if ($Machine -ne $ExpectedMachine) {
        $ActualHex = ('0x{0:X4}' -f $Machine)
        $ExpectedHex = ('0x{0:X4}' -f $ExpectedMachine)
        throw "PE machine mismatch for ${ArchLabel}: expected $ExpectedHex, found $ActualHex in $ExePath"
    }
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

Assert-PeArchitecture -ExePath $ExeSource -ExpectedMachine $ExpectedPeMachine -ArchLabel $Arch

$WorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("pinpaste-win-$Arch-" + [System.Guid]::NewGuid().ToString('N'))
$StageDir = Join-Path $WorkDir 'stage'
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

try {
    Copy-Item -LiteralPath $ExeSource -Destination (Join-Path $StageDir 'pinpaste.exe') -Force
    Copy-Item -LiteralPath (Join-Path $RepoRoot 'README.md') -Destination (Join-Path $StageDir 'README.md') -Force

    Copy-Item -LiteralPath (Join-Path $RepoRoot 'LICENSE') -Destination $StageDir
    $ReadmeZh = Join-Path $RepoRoot 'README.zh-CN.md'
    if (Test-Path -LiteralPath $ReadmeZh) {
        Copy-Item -LiteralPath $ReadmeZh -Destination (Join-Path $StageDir 'README.zh-CN.md') -Force
    }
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

    # 1. Portable .zip archive
    $ZipPath = Join-Path $ResolvedOutDir "PinPaste-$Version-windows-$Arch-portable.zip"
    if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $StageDir,
        $ZipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $false
    )
    Write-Sha256File -ArtifactPath $ZipPath

    # 2. Inno Setup installer (.exe)
    if (-not $SkipInstaller) {
        $Iscc = Find-IsccPath
        $IssPath = Join-Path $ScriptDir 'windows\pinpaste.iss'
        & $Iscc `
            "/DPinPasteVersion=$Version" `
            "/DPinPasteArch=$Arch" `
            "/DPinPasteStageDir=$StageDir" `
            "/DPinPasteOutDir=$ResolvedOutDir" `
            "/DPinPasteIconFile=$SetupIconPath" `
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
