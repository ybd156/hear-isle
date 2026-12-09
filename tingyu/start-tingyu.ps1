# Silent launcher for tingyu (Windows).
#
# Why not just Start-Process / ShellExecute:
#   Every rebuild produces a new, unsigned exe hash. Launching it through
#   ShellExecute raises the "Open File - Security Warning / unknown publisher"
#   dialog, which blocks on a machine with no one watching.
#   ProcessStartInfo with UseShellExecute = $false goes straight to
#   CreateProcess, so no dialog, and it returns immediately.
#
# tingyu.exe is built as a windowsgui binary, so it has no console window and
# no taskbar entry regardless.

$ErrorActionPreference = 'Stop'

$here   = Split-Path -Parent $MyInvocation.MyCommand.Path
$parent = Split-Path -Parent $here
$exe    = Join-Path $here 'tingyu.exe'
$data   = Join-Path $here 'data-real'
$logf   = Join-Path $data 'tingyu.log'

if (-not (Test-Path $exe)) {
    Write-Error "tingyu.exe not found: $exe"
    exit 1
}

$argList = @(
    '-library', (Join-Path $parent 'media-test'),
    '-data', $data,
    '-online-url', 'http://127.0.0.1:53000',
    '-tls-cert', (Join-Path $data 'tls\cert.pem'),
    '-tls-key',  (Join-Path $data 'tls\key.pem'),
    '-log-file', $logf
)

$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName        = $exe
$psi.Arguments       = ($argList | ForEach-Object {
    if ($_ -match '\s') { '"' + $_ + '"' } else { $_ }
}) -join ' '
$psi.WorkingDirectory = $here
$psi.UseShellExecute  = $false
$psi.CreateNoWindow   = $true

try {
    $p = [System.Diagnostics.Process]::Start($psi)
    exit 0
} catch {
    $errFile = Join-Path $here 'start-error.log'
    "{0}  launch failed: {1}" -f (Get-Date), $_.Exception.Message |
        Out-File -FilePath $errFile -Encoding UTF8 -Append
    exit 1
}
