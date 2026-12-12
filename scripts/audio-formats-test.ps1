# Makes a small real file of every audio format and decodes each one through
# the player's own decoder (smp.exe --decode-test), so a claimed format is a
# proved format. Formats ffmpeg cannot write are taken from the music library
# when it has one.
param(
    [string]$Exe = "$env:LOCALAPPDATA\Programs\Seamless Music Player\Seamless Music Player.exe",
    [string]$Dir = "$env:TEMP\smp-formats",
    [string]$Music = "G:\Music",
    [switch]$GenerateOnly
)

$ErrorActionPreference = "Stop"
$ff = "C:\Users\localuser\AppData\Local\Microsoft\WinGet\Packages\yt-dlp.FFmpeg_Microsoft.Winget.Source_8wekyb3d8bbwe\ffmpeg-N-129398-gbfce5ca571-win64-gpl\bin\ffmpeg.exe"
if (-not (Test-Path $ff)) {
    $found = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Filter ffmpeg.exe -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($found) { $ff = $found.FullName } else { throw "ffmpeg not found" }
}
New-Item -ItemType Directory -Force -Path $Dir | Out-Null
$tone = Join-Path $Dir "tone.wav"
& $ff -hide_banner -loglevel error -y -f lavfi -i "sine=frequency=440:duration=3" -ac 2 -ar 44100 $tone
if ($LASTEXITCODE -ne 0) { throw "could not make the tone" }

$tag = @("-metadata", "title=Test Tone", "-metadata", "artist=Seamless Test", "-metadata", "album=Format Test")
$jobs = @(
    @("mp3", @("-c:a", "libmp3lame", "-b:a", "192k")),
    @("flac", @("-c:a", "flac")),
    @("wav", @("-c:a", "pcm_s16le")),
    @("m4a", @("-c:a", "aac", "-b:a", "192k")),
    @("m4b", @("-c:a", "aac", "-b:a", "128k", "-f", "mp4")),
    @("aac", @("-c:a", "aac", "-b:a", "192k", "-f", "adts")),
    @("ogg", @("-c:a", "libvorbis")),
    @("oga", @("-c:a", "libvorbis")),
    @("opus", @("-c:a", "libopus", "-b:a", "128k")),
    @("wma", @("-c:a", "wmav2", "-b:a", "192k")),
    @("aiff", @("-c:a", "pcm_s16be")),
    @("aif", @("-c:a", "pcm_s16be")),
    @("amr", @("-c:a", "libopencore_amrnb", "-ar", "8000", "-ac", "1")),
    @("mka", @("-c:a", "flac")),
    @("ac3", @("-c:a", "ac3", "-b:a", "192k")),
    @("wv", @("-c:a", "wavpack")),
    @("tta", @("-c:a", "tta"))
)
$made = @()
foreach ($j in $jobs) {
    $ext = $j[0]
    $out = Join-Path $Dir "test.$ext"
    $ffargs = @("-hide_banner", "-loglevel", "error", "-y", "-i", $tone) + $j[1] + $tag + @($out)
    & $ff @ffargs
    if ($LASTEXITCODE -eq 0 -and (Test-Path $out)) { $made += $out } else { Write-Warning "could not make .$ext" }
}

# ape and mpc have no ffmpeg encoder: use one from the music library if it has one.
foreach ($ext in @("ape", "mpc")) {
    $found = Get-ChildItem $Music -Filter "*.$ext" -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($found) {
        Copy-Item $found.FullName (Join-Path $Dir "test.$ext") -Force
        $made += (Join-Path $Dir "test.$ext")
    } else {
        Write-Warning "no sample .$ext found in $Music"
    }
}
Remove-Item $tone -ErrorAction SilentlyContinue
"made $($made.Count) files in $Dir"
if ($GenerateOnly) { exit 0 }

$quoted = $made | ForEach-Object { '"' + $_ + '"' }
$out = Join-Path $Dir "decode-test.out"
$p = Start-Process -FilePath $Exe -ArgumentList (@("--decode-test") + $quoted) -Wait -PassThru `
    -WindowStyle Hidden -RedirectStandardOutput $out
Get-Content $out -ErrorAction SilentlyContinue
exit $p.ExitCode
