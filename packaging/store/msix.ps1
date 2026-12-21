# Run in a Windows SDK developer shell. Supply Partner Center product identity values.
param(
    [Parameter(Mandatory)][string]$Name,
    [Parameter(Mandatory)][string]$Publisher,
    [Parameter(Mandatory)][string]$PublisherDisplayName,
    [Parameter(Mandatory)][ValidateSet("x64","arm64")][string]$Arch,
    [Parameter(Mandatory)][string]$Exe
)
$ErrorActionPreference = "Stop"
$exePath = (Resolve-Path $Exe).Path
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$icons = "$root/assets/icons"
$pe = [IO.File]::ReadAllBytes($exePath)
$machine = [BitConverter]::ToUInt16($pe, [BitConverter]::ToInt32($pe, 60) + 4)
if ($machine -ne @{x64=0x8664;arm64=0xaa64}[$Arch]) { throw "Executable architecture mismatch" }
[xml]$manifest = Get-Content "$PSScriptRoot/AppxManifest.xml" -Raw
$version = (python "$root/packaging/ci/read-metadata.py" --field version)
if ($LASTEXITCODE -or $version -notmatch '^\d+\.\d+\.\d+$') { throw 'Expected stable Cargo version' }
$manifest.Package.Identity.Version = "$version.0"
$manifest.Package.Identity.Name = $Name
$manifest.Package.Identity.Publisher = $Publisher
$manifest.Package.Identity.ProcessorArchitecture = $Arch
$manifest.Package.Properties.PublisherDisplayName = $PublisherDisplayName
$stage = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
try {
    New-Item -ItemType Directory -Path "$stage/Assets" | Out-Null
    $manifest.Save("$stage/AppxManifest.xml")
    Copy-Item $exePath "$stage/pinpaste.exe"
    Copy-Item "$root/LICENSE","$root/assets/fonts/LICENSE-OFL.txt" $stage
    Copy-Item "$icons/windows/50.png" "$stage/Assets/StoreLogo.png"
    foreach ($size in 44,150) {
        Copy-Item "$icons/windows/$size.png" "$stage/Assets/Square${size}x${size}Logo.png"
    }
    foreach ($size in 16,24,32,48,256) {
        Copy-Item "$icons/linux/$size.png" "$stage/Assets/Square44x44Logo.targetsize-${size}_altform-unplated.png"
        Copy-Item "$icons/light/$size.png" "$stage/Assets/Square44x44Logo.targetsize-${size}_altform-lightunplated.png"
    }
    $out = "$root/target/candidates"
    New-Item -ItemType Directory -Force -Path $out | Out-Null
    $version = $manifest.Package.Identity.Version
    & makeappx.exe pack /o /d $stage /p "$out/PinPaste-$version-$Arch.msix"
    if ($LASTEXITCODE) { throw "MakeAppx failed" }
} finally {
    Remove-Item -Recurse -Force -LiteralPath $stage
}
