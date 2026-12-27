@echo off
rem stop.bat - stop the running screen (desktop version or browser version). For people; the launcher uses launcher_stop.bat.
rem   1. "exe --stop" asks the screen to exit. It does NOT interrupt anything:
rem        exit code 0 = stopped (or was not running)
rem        exit code 3 = not stopped: a data update is running, there are unsaved changes, or the screen does not answer
rem        exit code 1 = failed (asked, but it did not end in time)
rem   2. only on 3, it shows the reason and asks "force quit? (Y/N)". The default is N (30 seconds without a key = N).
rem      Y runs "exe --stop --force" (interrupts the data update; SymNavi / Excel are closed too).
rem   STOP_NOPAUSE=1 : called from another program. No question, no pause; 3 is returned as it is.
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
start "" /b /wait "%EXE%" --stop
set RC=%ERRORLEVEL%
if not "%RC%"=="3" goto done
if "%STOP_NOPAUSE%"=="1" goto done
echo.
choice /C YN /N /T 30 /D N /M "Force quit anyway? The running work is interrupted. [Y/N] (default N): "
if not "%ERRORLEVEL%"=="1" goto done
start "" /b /wait "%EXE%" --stop --force
set RC=%ERRORLEVEL%
:done
echo.
echo exit code: %RC%
if not "%STOP_NOPAUSE%"=="1" pause
exit /b %RC%
