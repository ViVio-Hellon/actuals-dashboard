@echo off
rem launcher_stop.bat - stop for the launcher (contract v1, section 8). Prints one line of text. Never asks a question.
rem   exit code 0 = stopped / 3 = busy or unsaved, not stopped / 1 = failed. "launcher_stop.bat --force" forces.
setlocal
set EXE=
if exist "%~dp0ActualsDashboard.exe" set "EXE=%~dp0ActualsDashboard.exe"
if not defined EXE for %%f in ("%~dp0*.exe") do if not defined EXE set "EXE=%%~ff"
if not defined EXE (
  echo The tool exe was not found: %~dp0
  exit /b 1
)
start "" /b /wait "%EXE%" --stop %*
exit /b %errorlevel%
