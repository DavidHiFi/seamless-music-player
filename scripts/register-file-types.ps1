# Makes Vinyl the per-user default for every audio type it
# owns, then checks each one through the shell. Run it again after updating or
# moving the app: the registered command holds the exe's full path.
param(
    [string]$Exe = "$env:LOCALAPPDATA\Programs\Vinyl\Vinyl.exe",
    [switch]$VerifyOnly
)
$ErrorActionPreference = "Stop"
if (-not (Test-Path $Exe)) { throw "Vinyl is not installed at $Exe" }
$log = Join-Path $env:APPDATA "Vinyl\file-types.log"
$arg = if ($VerifyOnly) { "--verify-file-types" } else { "--register-file-types" }
# The app is a windowless program: it writes its report to the log file, so
# wait for it and read that rather than trusting console output.
$p = Start-Process -FilePath $Exe -ArgumentList $arg -Wait -PassThru -WindowStyle Hidden
Get-Content $log -ErrorAction SilentlyContinue
exit $p.ExitCode
