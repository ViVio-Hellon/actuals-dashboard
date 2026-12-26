@echo off
rem stop.bat - stop the running screen (desktop version or browser version).
rem   1. asks the screen to exit (same as the [quit] button; asks first if a data update is running)
rem   2. if it does not answer or does not exit in 15 seconds, kills the process (taskkill /T /F) and removes the lock
setlocal
cd /d "%~dp0"
set EXE=
if exist "%~dp0ActualsDashboard.exe" set "EXE=%~dp0ActualsDashboard.exe"
if not defined EXE for %%f in ("%~dp0*.exe") do if not defined EXE set "EXE=%%~ff"
if not defined EXE (
  echo The tool exe was not found next to this file.
  if not "%STOP_NOPAUSE%"=="1" pause
  exit /b 2
)
"%EXE%" --stop
set RC=%ERRORLEVEL%
echo.
echo exit code: %RC%
rem STOP_NOPAUSE=1 : called from another program (no pause)
if not "%STOP_NOPAUSE%"=="1" pause
exit /b %RC%
