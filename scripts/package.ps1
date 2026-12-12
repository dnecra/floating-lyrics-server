param(
    [string]$Version = "2.0.0",
    [string]$Target = "x64"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    cargo build --release -p lyric-server
    $exe = Join-Path $root "target\release\lyric-server.exe"
    if (-not (Test-Path $exe)) { throw "Missing $exe" }

    $arch = if ($Target -eq "arm64") { "arm64" } else { "x64" }
    $outName = "lyrics-smtc-$arch-$Version.7z"
    $sevenZip = Get-Command 7z -ErrorAction SilentlyContinue
    if ($sevenZip) {
        & $sevenZip.Source a -t7z -mx=9 $outName $exe
        Write-Host "Packaged $outName"
    } else {
        $zipName = "lyrics-smtc-$arch-$Version.zip"
        Compress-Archive -Path $exe -DestinationPath $zipName -Force
        Write-Host "7z not found; packaged $zipName instead"
    }
} finally {
    Pop-Location
}
