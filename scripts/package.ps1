<#
Packages the built Vinyl into the release zip the deps script installs from.
Reads the version from Cargo.toml unless -Version is given, copies target\release\smp.exe
across as 'Vinyl.exe' (plus LICENSE when the repo has one), zips that to
dist\Vinyl-<v>-win64.zip and writes dist\SHA256SUMS. It never builds.
#>
param([string]$Version)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent

if (-not $Version) {
    $cargo = Join-Path $repo 'Cargo.toml'
    if (-not (Test-Path $cargo)) { throw "No Cargo.toml beside this script's folder ($repo). Pass -Version instead." }
    foreach ($line in (Get-Content $cargo)) {
        if ($line -match '^\s*version\s*=\s*"([^"]+)"') { $Version = $Matches[1]; break }
    }
    if (-not $Version) { throw 'Cargo.toml has no version = "..." line.' }
}

$exe = Join-Path $repo 'target\release\smp.exe'
if (-not (Test-Path $exe)) { throw "No built exe at $exe. Run cargo build --release first; this script never builds." }

$dist = Join-Path $repo 'dist'
$zipName = 'Vinyl-' + $Version + '-win64.zip'
$zipPath = Join-Path $dist $zipName
$stage = Join-Path ([IO.Path]::GetTempPath()) ('smp-package-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Force $stage, $dist
try {
    $program = Join-Path $stage 'Vinyl.exe'
    Copy-Item -LiteralPath $exe -Destination $program
    $info = (Get-Item -LiteralPath $program).VersionInfo
    if ($info.FileDescription -cne 'Vinyl' -or $info.ProductName -cne 'Vinyl' -or
        $info.OriginalFilename -cne 'Vinyl.exe' -or $info.InternalName -cne 'Vinyl') {
        throw 'The Windows program details must all say Vinyl before publishing.'
    }
    if ($Version -notmatch 'nightly' -and $info.ProductVersion -ne $Version) {
        throw "This copy is $($info.ProductVersion), expected $Version."
    }
    $lic = Join-Path $repo 'LICENSE'
    if (Test-Path $lic) { Copy-Item $lic $stage }
    if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zipPath -Force
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        $programs = @($archive.Entries | Where-Object { $_.Name -like '*.exe' })
        if ($programs.Count -ne 1 -or $programs[0].FullName -cne 'Vinyl.exe' -or
            $zipName -cne "Vinyl-$Version-win64.zip") { throw 'Incorrect Vinyl package name.' }
    } finally { $archive.Dispose() }
    $hash = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLower()
    [IO.File]::WriteAllText((Join-Path $dist 'SHA256SUMS'), "$hash  $zipName`r`n", (New-Object Text.UTF8Encoding($false)))
    Write-Output "Packaged $zipName ($hash)"
} finally {
    Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
}
