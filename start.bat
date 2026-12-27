@echo off
rem start.bat - backup / diagnostic launcher: the browser version (127.0.0.1, a new port each time), with this console open for logs.
rem   start.bat                                   open the browser screen
rem   start.bat --no-browser                      only start the screen server (open it yourself)
rem   start.bat --import-workbook old.xlsm        import DATA / overrides from the old workbook (migration)
rem The normal launcher is Start.vbs (desktop version, no port).
setlocal
cd /d "%~dp0"
call :find_exe
if not defined EXE (
  echo The tool exe was not found next to this file.
  pause
  exit /b 2
)
if "%~1"=="" (
  start "" /b /wait "%EXE%" --browser
) else (
  start "" /b /wait "%EXE%" %*
)
echo.
echo exit code: %ERRORLEVEL%
pause
exit /b

:find_exe
set EXE=
if exist "%~dp0ActualsDashboard.exe" set "EXE=%~dp0ActualsDashboard.exe" & exit /b
for %%f in ("%~dp0*.exe") do if not defined EXE set "EXE=%%~ff"
exit /b
