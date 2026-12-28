@echo off
rem Trial launcher (double-click). Opens the desktop version with the COPY of the settings and data in .\trial-data.
rem It never reads or writes the real settings (the tool folder config) or the shared DB.
rem Close the window (or the [quit] button) to end. Delete this folder when you are done.
rem   trial browser   : opens the browser version instead (a new port each time)
setlocal
cd /d "%~dp0"
if not exist "%~dp0trial-data\" (
  echo trial-data was not found next to this file. Extract the whole zip first.
  pause
  exit /b 2
)
set "ACTUALS_DASHBOARD_HOME=%~dp0trial-data"
set "ACTUALS_TOOL_CONFIG={DATA}/config"
set EXE=
if exist "%~dp0ActualsDashboard.exe" set "EXE=%~dp0ActualsDashboard.exe"
if not defined EXE for %%f in ("%~dp0*.exe") do if not defined EXE set "EXE=%%~ff"
if not defined EXE (
  echo The tool exe was not found next to this file.
  pause
  exit /b 2
)
if /i "%~1"=="browser" (
  start "" "%EXE%" --browser
) else (
  start "" "%EXE%"
)
exit /b 0
