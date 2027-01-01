# Automatic checks that used to wait for a real PC (run on the Windows runner). ASCII only.
#   1. sample data: the old version (0.3.0) imports the sample workbook (987 lots)
#   2. compare_versions.mjs: the old and the new version give the same API answers on that data
#   3. ui_check.mjs: press the buttons (browser = Edge, desktop = the WebView2 window): open / show / save / stop / second launch
#      screen_life.mjs: a real Edge: background tab put to sleep for 5 min, closed window, two tabs; desktop: stop right after start / restore
#   4. compare_versions.mjs --back: the old version still opens the data after the new version used it
#   5. the trial folder (artifact): exe + config + trial launcher + a copy of the data. Missing files fail the job.
#      The trial launcher is run from a copy and must start the tool on the trial data only.
param(
    [Parameter(Mandatory = $true)][string]$NewExe,
    [Parameter(Mandatory = $true)][string]$OldCli,
    [Parameter(Mandatory = $true)][string]$Book,
    [Parameter(Mandatory = $true)][string]$Work,
    [Parameter(Mandatory = $true)][string]$Trial
)
$ErrorActionPreference = 'Stop'
$fail = 0
function Say([bool]$Ok, [string]$Name, [string]$Detail = '') {
    if ($Ok) { Write-Host "[OK] $Name $Detail" } else { Write-Host "[NG] $Name $Detail"; $script:fail++ }
}
function Use-Home([string]$Dir) {
    $env:ACTUALS_DASHBOARD_HOME = $Dir
    $env:ACTUALS_TOOL_CONFIG = '{DATA}/config'
    $env:ACTUALS_NO_DIALOG = '1'
}
function Import-Sample([string]$Exe, [string]$Dir) {
    Use-Home $Dir
    $p = Start-Process -FilePath $Exe -ArgumentList @('--import-workbook', ('"' + $Book + '"'), '--with-conditions') -Wait -PassThru -NoNewWindow -RedirectStandardOutput (Join-Path $Work 'import.txt')
    if ($p.ExitCode -ne 0) { throw "import failed ($Exe): $($p.ExitCode)" }
}
function Copy-Data([string]$From, [string]$To) {
    if (Test-Path $To) { Remove-Item -Recurse -Force $To }
    Copy-Item -Recurse $From $To
    $rt = Join-Path $To 'runtime'
    if (Test-Path $rt) { Remove-Item -Recurse -Force $rt }
}
New-Item -ItemType Directory -Force $Work | Out-Null
$A = Join-Path $Work 'old-data'
if (Test-Path $A) { Remove-Item -Recurse -Force $A }
Import-Sample $OldCli $A
Say $true 'sample data made by the old version (0.3.0)'

$Root = Split-Path -Parent $PSScriptRoot
$Expect = Join-Path $Work 'expect'
node (Join-Path $PSScriptRoot 'compare_versions.mjs') --old $OldCli --new $NewExe --home (Join-Path $Work 'cmp') --out $Expect 2>&1 | Out-Null
Copy-Data $A (Join-Path $Work 'cmp')
node (Join-Path $PSScriptRoot 'compare_versions.mjs') --old $OldCli --new $NewExe --home (Join-Path $Work 'cmp') --out $Expect
Say ($LASTEXITCODE -eq 0) 'same answers as the old version on the same data'

foreach ($mode in @('browser', 'desktop')) {
    $d = Join-Path $Work "ui-$mode"
    Copy-Data $A $d
    node (Join-Path $PSScriptRoot 'ui_check.mjs') --exe $NewExe --home $d --mode $mode --expect (Join-Path $Expect 'expected_month.json')
    Say ($LASTEXITCODE -eq 0) "screen operated by the buttons ($mode)"
}
node (Join-Path $PSScriptRoot 'screen_life.mjs') --exe $NewExe --home $A --work $Work
Say ($LASTEXITCODE -eq 0) 'background / close / restore with a real Edge and the desktop window'
node (Join-Path $PSScriptRoot 'compare_versions.mjs') --old $OldCli --home (Join-Path $Work 'ui-desktop') --back
Say ($LASTEXITCODE -eq 0) 'the old version still opens the data after the new version used it'

# ---- the trial folder
if (Test-Path $Trial) { Remove-Item -Recurse -Force $Trial }
New-Item -ItemType Directory -Force (Join-Path $Trial 'config') | Out-Null
Copy-Item $NewExe (Join-Path $Trial 'ActualsDashboard.exe')
Copy-Item (Join-Path $Root 'config/app.json') (Join-Path $Trial 'config/app.json')
Copy-Item (Join-Path $Root 'trial/*') $Trial
Copy-Data $A (Join-Path $Trial 'trial-data')
Get-ChildItem (Join-Path $Trial 'trial-data/logs') -Recurse -File -ErrorAction SilentlyContinue | Remove-Item -Force
$bat = Get-ChildItem $Trial -Filter '*.bat' | Select-Object -First 1
$need = @('ActualsDashboard.exe', 'config/app.json', 'trial-data/shared/actuals_history.sqlite3', 'trial-data/shared/actuals_master.sqlite3')
foreach ($n in $need) { Say (Test-Path (Join-Path $Trial $n)) "trial folder has $n" }
Say ($null -ne $bat) 'trial folder has the trial launcher (.bat)'
Say ((Get-ChildItem $Trial -Filter '*.txt').Count -ge 1) 'trial folder has the readme'
Say (-not (Test-Path (Join-Path $Trial 'config/settings.json'))) 'trial folder has no real settings'

# run the trial launcher from a copy, as a person would (double-click = cmd /c)
$T2 = Join-Path $Work 'trial-run'
if (Test-Path $T2) { Remove-Item -Recurse -Force $T2 }
Copy-Item -Recurse $Trial $T2
Remove-Item Env:ACTUALS_DASHBOARD_HOME, Env:ACTUALS_TOOL_CONFIG -ErrorAction SilentlyContinue
$bat2 = Get-ChildItem $T2 -Filter '*.bat' | Select-Object -First 1
Start-Process -FilePath 'cmd.exe' -ArgumentList @('/c', ('"' + $bat2.FullName + '"')) -WorkingDirectory $T2 | Out-Null
Use-Home (Join-Path $T2 'trial-data')
$exe2 = Join-Path $T2 'ActualsDashboard.exe'
$ready = $false
for ($i = 0; $i -lt 60 -and -not $ready; $i++) {
    Start-Sleep -Seconds 1
    $s = & $exe2 --status | Out-String
    if ($LASTEXITCODE -eq 0) { $ready = $true }
}
Say $ready 'the trial launcher opens the tool on the trial data' $s.Trim()
$stop = & $exe2 --stop | Out-String
Say ($LASTEXITCODE -eq 0) 'the trial tool stops' $stop.Trim()
Say (Test-Path (Join-Path $T2 'trial-data/runtime')) 'the trial tool used trial-data (runtime is inside it)'
Say (-not (Test-Path (Join-Path $T2 'config/settings.json'))) 'the trial tool did not write settings next to the exe'
$home0 = Join-Path $env:USERPROFILE 'ActualsDashboard'
Say (-not (Test-Path (Join-Path $home0 'runtime/state.json'))) 'the trial tool did not use the normal data place'

if ($fail -gt 0) { Write-Host "FAILED: $fail"; exit 1 }
Write-Host 'e2e: all passed'
exit 0
