# Proves that opening files reaches the player. It starts a hidden test copy
# with its own profile and instance name (the real app is never touched),
# hands it a file through a second launch, and checks the open log. Then it
# checks a cold start the same way. The test copy is closed at the end.
param(
    [string]$Exe = "$env:LOCALAPPDATA\Programs\Seamless Music Player\Seamless Music Player.exe",
    [string]$Dir = "$env:TEMP\smp-open-test",
    [string]$File = "$env:TEMP\smp-formats\test.wav"
)
$ErrorActionPreference = "Stop"
if (-not (Test-Path $File)) { throw "no test file at ${File}: run audio-formats-test.ps1 -GenerateOnly first" }
$Dir = [IO.Path]::GetFullPath($Dir)
Remove-Item $Dir -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $Dir | Out-Null
$env:SMP_INSTANCE = "smp-open-test"
$env:SMP_DATA_DIR = $Dir
$log = Join-Path $Dir "open.log"
$wanted = (Resolve-Path $File).Path
$ok = $true
$first = $null
try {
    # Warm copy: hidden, own profile, own instance.
    $first = Start-Process -FilePath $Exe -ArgumentList "--hidden" -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 5
    # A second launch must hand the file over and exit, not start a second app.
    $second = Start-Process -FilePath $Exe -ArgumentList ('"' + $wanted + '"') -PassThru -WindowStyle Hidden
    if (-not $second.WaitForExit(15000)) {
        "FAIL the second launch did not exit (no hand-off)"
        $ok = $false
    }
    Start-Sleep -Seconds 2
    $lines = @(Get-Content $log -ErrorAction SilentlyContinue)
    if ($lines -match [regex]::Escape($wanted)) {
        "PASS hand-off to the running copy: $wanted"
    } else {
        "FAIL the running copy never logged the file. Log: $($lines -join ' | ')"
        $ok = $false
    }
    Stop-Process -Id $first.Id -Force -ErrorAction SilentlyContinue
    $first = $null
    Start-Sleep -Seconds 1

    # Cold start: no running copy, the file itself starts the app.
    Remove-Item $log -Force -ErrorAction SilentlyContinue
    $cold = Start-Process -FilePath $Exe -ArgumentList ('--hidden "' + $wanted + '"') -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 5
    $lines = @(Get-Content $log -ErrorAction SilentlyContinue)
    if ($lines -match [regex]::Escape($wanted)) {
        "PASS cold start plays the file: $wanted"
    } else {
        "FAIL cold start never logged the file. Log: $($lines -join ' | ')"
        $ok = $false
    }
    Stop-Process -Id $cold.Id -Force -ErrorAction SilentlyContinue
} finally {
    if ($first) { Stop-Process -Id $first.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item Env:SMP_INSTANCE, Env:SMP_DATA_DIR -ErrorAction SilentlyContinue
}
if ($ok) { exit 0 } else { exit 1 }
