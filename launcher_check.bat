@echo off
rem launcher_check.bat - status for the launcher (contract v1, section 8). Prints one line of text.
rem   exit code 0 = usable / 2 = starting / 1 = not running. Only calls the exe; no pause.
setlocal
set EXE=
if exist "%~dp0ActualsDashboard.exe" set "EXE=%~dp0ActualsDashboard.exe"
if not defined EXE for %%f in ("%~dp0*.exe") do if not defined EXE set "EXE=%%~ff"
if not defined EXE (
  echo The tool exe was not found: %~dp0
  exit /b 1
)
start "" /b /wait "%EXE%" --status --text
exit /b %errorlevel%
