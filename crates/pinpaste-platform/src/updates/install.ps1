$ErrorActionPreference = 'Stop'
$target = $env:PP_TARGET
$root = Split-Path -LiteralPath $target
$file = $env:PP_FILE
$stage = Split-Path -LiteralPath $file
$parent = Get-Process -Id ([int]$env:PP_PID)
if ($env:PP_MODE -eq 'portable') {
    $next = Join-Path $root ('.pinpaste-' + [guid]::NewGuid() + '.exe')
    $backup = $next + '.old'
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($file)
    try {
        $entry = $zip.GetEntry('pinpaste.exe')
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $next, $false)
    } finally { $zip.Dispose() }
}
[IO.File]::WriteAllText($env:PP_READY, 'ready')
$parent.WaitForExit()
try {
    if ($env:PP_MODE -eq 'setup') {
        $argsSetup = '/SP- /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOCLOSEAPPLICATIONS /DIR=' + [char]34 + $root + [char]34
        $setup = Start-Process -FilePath $file -ArgumentList $argsSetup -PassThru -Wait
        if ($setup.ExitCode -ne 0) { throw 'Update cancelled or failed' }
    } else {
        [IO.File]::Replace($next,$target,$backup)
    }
    Start-Process -FilePath $target
    if ($backup) { Remove-Item -LiteralPath $backup -ErrorAction SilentlyContinue }
} catch {
    if ($backup -and [IO.File]::Exists($backup)) { [IO.File]::Replace($backup,$target,$null) }
    Start-Process -FilePath $target
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
}
