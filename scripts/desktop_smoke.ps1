# desktop_smoke.ps1 - start the real exe and check it (run on GitHub Actions Windows; no Python is used).
#
# Checks:
#   1. the desktop window gets its screen (the log has the "screen opened (desktop)" line:
#      WebView -> exe -> screen API -> exe -> WebView went round once)
#   2. no process of the exe (exe and its WebView children) listens on a TCP port
#   3. a second exe started while the first runs ends at once, and the first keeps running
#   4. while the desktop version runs, the browser version (exe --browser) does not start (exit code 5)
#   5. stop.bat (STOP_NOPAUSE=1) makes the window go through the close check and end by itself (exit code 0)
#   6. after the exe ends, none of its child processes are left
#   7. the same with Python removed from PATH (the exe does not need Python)
#   8. the browser version (exe --browser --no-browser) answers on 127.0.0.1 and stop.bat stops it
#
# Usage: powershell -File scripts/desktop_smoke.ps1 -Exe <path of the exe> [-Timeout 120]
# Work folders (settings, shared, logs) are made in a temp folder; real data is not touched.
param(
  [Parameter(Mandatory = $true)][string]$Exe,
  [double]$Timeout = 120
)
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$Exe = (Resolve-Path $Exe).Path
$Work = Join-Path ([System.IO.Path]::GetTempPath()) ("actuals_smoke_" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $Work | Out-Null
$Home2 = Join-Path $Work "home"
$script:ok = $true

function Say([bool]$good, [string]$text) {
  if ($good) { Write-Host "[OK] $text" } else { Write-Host "[NG] $text"; $script:ok = $false }
}

# Python must not be needed: take every folder that has python.exe out of PATH for the exe
$NoPyPath = ($env:PATH -split ";" | Where-Object { $_ -and -not (Test-Path (Join-Path $_ "python.exe")) -and $_ -notmatch "(?i)python" }) -join ";"

function Start-Tool([string[]]$ArgList, [hashtable]$Extra = @{}) {
  $si = New-Object System.Diagnostics.ProcessStartInfo
  $si.FileName = $Exe
  $si.Arguments = ($ArgList | ForEach-Object { if ($_ -match "\s") { '"' + $_ + '"' } else { $_ } }) -join " "
  $si.UseShellExecute = $false
  $si.WorkingDirectory = $Root
  $si.EnvironmentVariables["ACTUALS_DASHBOARD_HOME"] = $Home2
  $si.EnvironmentVariables["ACTUALS_NO_DIALOG"] = "1"
  $si.EnvironmentVariables["PATH"] = $NoPyPath
  foreach ($k in $Extra.Keys) { $si.EnvironmentVariables[$k] = $Extra[$k] }
  $p = [System.Diagnostics.Process]::Start($si)
  $null = $p.Handle  # keep the handle so ExitCode can be read later
  return $p
}

function Get-Tree([int]$TopPid) {
  # descendants of TopPid. A process born before its "parent" is not a child (Windows reuses numbers)
  $rows = Get-CimInstance Win32_Process | ForEach-Object {
    [pscustomobject]@{ Id = [int]$_.ProcessId; Parent = [int]$_.ParentProcessId; Born = $_.CreationDate; Name = $_.Name }
  }
  $born = @{}
  foreach ($r in $rows) { $born[$r.Id] = $r.Born }
  $found = New-Object System.Collections.ArrayList
  $frontier = New-Object System.Collections.Stack
  $frontier.Push($TopPid)
  while ($frontier.Count -gt 0) {
    $parent = $frontier.Pop()
    foreach ($r in $rows) {
      if ($r.Parent -eq $parent -and -not ($found | Where-Object { $_.Id -eq $r.Id }) -and ($null -eq $born[$parent] -or $r.Born -ge $born[$parent])) {
        [void]$found.Add($r)
        $frontier.Push($r.Id)
      }
    }
  }
  return $found
}

function Text-Log {
  $dir = Join-Path $Home2 "logs\actualsdashboard"
  if (-not (Test-Path $dir)) { return "" }
  return (Get-ChildItem $dir -Filter "actualsdashboard_*.log" | ForEach-Object { Get-Content $_.FullName -Raw -Encoding UTF8 }) -join "`n"
}

function Show-Logs {
  Get-ChildItem (Join-Path $Home2 "logs") -Recurse -Filter "*.log" -ErrorAction SilentlyContinue | ForEach-Object {
    Write-Host "--- $($_.Name)"
    Get-Content $_.FullName -Tail 30 -Encoding UTF8 | ForEach-Object { Write-Host $_ }
  }
}

function Alive([int]$Id) { return $null -ne (Get-Process -Id $Id -ErrorAction SilentlyContinue) }

$Opened = [string]::Concat([char]0x753B, [char]0x9762, [char]0x3092, [char]0x958B, [char]0x304D, [char]0x307E, [char]0x3057, [char]0x305F,
                           [char]0xFF08, [char]0x30C7, [char]0x30B9, [char]0x30AF, [char]0x30C8, [char]0x30C3, [char]0x30D7, [char]0x7248, [char]0xFF09)  # the "screen opened (desktop)" log line

try {
  # ---------------------------------------------------------------- desktop version
  $app = Start-Tool @()
  Write-Host "started: pid=$($app.Id) work=$Work"
  $t0 = Get-Date
  $seen = $false
  while (((Get-Date) - $t0).TotalSeconds -lt $Timeout) {
    if ($app.HasExited) { Say $false "the exe ended first (exit code $($app.ExitCode))"; break }
    if ((Text-Log).Contains($Opened)) { $seen = $true; break }
    Start-Sleep -Milliseconds 500
  }
  if ($seen) { Say $true ("the window got its screen ({0:N1} s)" -f ((Get-Date) - $t0).TotalSeconds) }
  elseif (-not $app.HasExited) { Say $false "no screen in time. log tail:"; Show-Logs }

  if (-not $app.HasExited) {
    Start-Sleep -Seconds 2
    $tree = @(Get-Tree $app.Id)
    $ids = @($app.Id) + @($tree | ForEach-Object { $_.Id })
    $listen = @(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object { $ids -contains [int]$_.OwningProcess })
    Say ($listen.Count -eq 0) ("no process listens on a port (checked {0} processes){1}" -f $ids.Count, $(if ($listen.Count) { ": " + (($listen | ForEach-Object { "$($_.OwningProcess):$($_.LocalPort)" }) -join ", ") } else { "" }))
    $py = @($tree | Where-Object { $_.Name -match "(?i)^pythonw?\.exe$" })
    Say ($py.Count -eq 0) "no Python process under the exe"

    # second launch
    $second = Start-Tool @()
    if (-not $second.WaitForExit(30000)) { $second.Kill(); Say $false "the second exe did not end in 30 s (two are running)" }
    else { Say (-not $app.HasExited) "the second exe ended at once (exit code $($second.ExitCode)) and the first keeps running" }

    # browser version refused
    $b = Start-Tool @("--browser", "--no-browser", "--port", "0")
    if (-not $b.WaitForExit(120000)) { $b.Kill(); Say $false "the browser version did not end" }
    else { Say (($b.ExitCode -eq 5) -and -not $app.HasExited) "while the desktop version runs, the browser version did not start (exit code $($b.ExitCode), 5 expected)" }

    # stop.bat
    $env:STOP_NOPAUSE = "1"
    $env:ACTUALS_DASHBOARD_HOME = $Home2
    $env:ACTUALS_NO_DIALOG = "1"
    $out = & cmd /c (Join-Path $Root "stop.bat") 2>&1 | Out-String
    $stopRc = $LASTEXITCODE
    $ended = $app.WaitForExit(30000)
    if ($ended -and $stopRc -eq 0 -and $app.ExitCode -eq 0) { Say $true "stop.bat (STOP_NOPAUSE=1) made the window end by itself (exit code 0)" }
    else { Say $false "stop.bat did not stop it (stop.bat $stopRc, exe $(if ($ended) { $app.ExitCode } else { 'running' }))"; Write-Host $out }
    if (-not $app.HasExited) { $app.Kill(); $app.WaitForExit(30000) | Out-Null }

    $deadline = (Get-Date).AddSeconds(20)
    while ((Get-Date) -lt $deadline -and @($tree | Where-Object { Alive $_.Id }).Count -gt 0) { Start-Sleep -Milliseconds 500 }
    $left = @($tree | Where-Object { Alive $_.Id })
    Say ($left.Count -eq 0) ("no child process is left after the exe ended{0}" -f $(if ($left.Count) { ": " + (($left | ForEach-Object { "$($_.Id) $($_.Name)" }) -join ", ") } else { "" }))
  }

  # ---------------------------------------------------------------- browser version (backup)
  $web = Start-Tool @("--browser", "--no-browser", "--port", "0")
  $info = Join-Path $Home2 "runtime\server.json"
  $url = ""
  $t0 = Get-Date
  while (((Get-Date) - $t0).TotalSeconds -lt 60 -and -not $web.HasExited) {
    if (Test-Path $info) {
      $j = Get-Content $info -Raw -Encoding UTF8 | ConvertFrom-Json
      if ($j.url) { $url = $j.url; break }
    }
    Start-Sleep -Milliseconds 300
  }
  if (-not $url) { Say $false "the browser version did not start"; Show-Logs }
  else {
    $health = Invoke-RestMethod -Uri ($url + "api/health") -TimeoutSec 10
    Say ($health.ready -eq $true) "the browser version answers on $url"
    $out = & cmd /c (Join-Path $Root "stop.bat") 2>&1 | Out-String
    $stopRc = $LASTEXITCODE
    $ended = $web.WaitForExit(30000)
    if ($ended -and $stopRc -eq 0 -and $web.ExitCode -eq 0) { Say $true "stop.bat stopped the browser version (exit code 0)" }
    else { Say $false "stop.bat did not stop the browser version (stop.bat $stopRc)"; Write-Host $out }
  }
  if (-not $web.HasExited) { $web.Kill() }
}
finally {
  Remove-Item -Recurse -Force $Work -ErrorAction SilentlyContinue
}
Write-Host ("result: " + $(if ($script:ok) { "OK" } else { "NG" }))
if ($script:ok) { exit 0 } else { exit 1 }
