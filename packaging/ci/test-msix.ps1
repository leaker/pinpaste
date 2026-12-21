# Disposable signing test only. No certificates are installed as trusted roots.
param([Parameter(Mandatory)][ValidateSet('x64','arm64')][string]$Arch,
      [Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'Use a disposable CI runner' }
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\makeappx.exe" |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
if (!$sdk) { throw 'Missing Windows SDK' }
$env:Path = "$($sdk.DirectoryName);$env:Path"
$publisher = 'CN=PinPaste Rehearsal'
& "$root/packaging/store/msix.ps1" -Arch $Arch -Exe $Exe -Name 'PinPaste.Rehearsal' -Publisher $publisher -PublisherDisplayName 'PinPaste Rehearsal'
$msix = (Get-ChildItem "$root/target/candidates/PinPaste-*-$Arch.msix" | Select-Object -First 1).FullName
$work = Join-Path $env:RUNNER_TEMP ([guid]::NewGuid().ToString())
$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $publisher -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddDays(1)
try {
    & signtool.exe sign /fd SHA256 /sha1 $cert.Thumbprint $msix
    if ($LASTEXITCODE) { throw 'MSIX test signing failed' }
    & makeappx.exe unpack /o /p $msix /d $work
    if ($LASTEXITCODE) { throw 'MSIX extraction failed' }
    [xml]$app = Get-Content "$work/AppxManifest.xml" -Raw
    if ($app.Package.Identity.ProcessorArchitecture -ne $Arch -or $app.Package.Identity.Publisher -ne $publisher -or
        $app.Package.Identity.Name -ne 'PinPaste.Rehearsal' -or $app.Package.Applications.Application.Executable -ne 'pinpaste.exe') {
        throw 'MSIX identity or launch target mismatch'
    }
    if ((Get-FileHash "$work/pinpaste.exe").Hash -ne (Get-FileHash $Exe).Hash) { throw 'App changed' }
    if (!(Test-Path "$work/AppxSignature.p7x")) { throw 'Signature missing' }
    Write-Host "Verified $Arch MSIX packing, disposable signing, package identity and byte-for-byte executable"
} finally {
    Remove-Item -LiteralPath $cert.PSPath -DeleteKey
    Remove-Item -LiteralPath $msix -Force
    if (Test-Path $work) { Remove-Item -LiteralPath $work -Recurse -Force }
}
