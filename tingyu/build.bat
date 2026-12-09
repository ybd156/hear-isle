@echo off
rem Build both binaries: silent GUI one (no console window) and a console one for debugging.
rem Order matters: sync deploy copies first, then gates (a red gate must not produce a shipping
rem exe), then the two builds. Gates need node on PATH; `call` is required because node is a
rem .cmd shim and without `call` control never returns to this script.
setlocal
cd /d "%~dp0"
set GO=D:\AItool\go\bin\go.exe
if not exist "%GO%" set GO=go

echo [1/5] sync deploy copies  (deploy-tingyu is the docker build context)
robocopy lxhost ..\deploy-tingyu\lxhost /MIR /NFL /NDL /NJH /NJS /NP >nul
if errorlevel 8 goto :err
copy /Y ..\online\service.py ..\deploy-tingyu\online\service.py >nul
if errorlevel 1 goto :err

echo [2/5] gates  (assets / api contract / acceptance hygiene / deploy sync / docs counts)
where node >nul 2>nul
if errorlevel 1 (
  echo BUILD FAILED: node not found on PATH - tools\gates\run.mjs needs it
  exit /b 1
)
call node tools\gates\run.mjs
if errorlevel 1 goto :err

rem Stamp goes into the binary so index.html can ask for ?v=<appVersion>-<stamp>
rem and every rebuild busts the browser cache without hand-editing the version string.
for /f %%i in ('powershell -NoProfile -Command "Get-Date -Format yyyyMMdd-HHmm"') do set STAMP=%%i
if "%STAMP%"=="" set STAMP=dev
echo       build stamp: %STAMP%

echo [3/5] tingyu.exe  (windowsgui, no console window)
"%GO%" build -trimpath -ldflags "-s -w -X main.buildStamp=%STAMP% -H=windowsgui" -o tingyu.exe . || goto :err
echo [4/5] tingyu-console.exe  (debug, keeps stdout/stderr)
"%GO%" build -trimpath -ldflags "-s -w -X main.buildStamp=%STAMP%" -o tingyu-console.exe . || goto :err

echo [5/5] done
echo.
dir /b tingyu.exe tingyu-console.exe
exit /b 0

:err
echo BUILD FAILED
exit /b 1
