@echo off
rem Build both binaries: silent GUI one (no console window) and a console one for debugging.
rem Order matters: sync deploy copies first, then gates (a red gate must not produce a shipping
rem exe), then the two builds. Gates need node on PATH; `call` is required because node is a
rem .cmd shim and without `call` control never returns to this script.
setlocal
cd /d "%~dp0"
set GO=D:\AItool\go\bin\go.exe
if not exist "%GO%" set GO=go

echo [1/6] sync deploy copies  (deploy-tingyu is the docker build context)
robocopy lxhost ..\deploy-tingyu\lxhost /MIR /NFL /NDL /NJH /NJS /NP >nul
if errorlevel 8 goto :err
copy /Y ..\online\service.py ..\deploy-tingyu\online\service.py >nul
if errorlevel 1 goto :err

echo [2/6] gates  (assets / api contract / acceptance hygiene / deploy sync / docs counts)
where node >nul 2>nul
if errorlevel 1 (
  echo BUILD FAILED: node not found on PATH - tools\gates\run.mjs needs it
  exit /b 1
)
call node tools\gates\run.mjs
if errorlevel 1 goto :err

rem Three Go gates: formatting, static checks, tests. This step used to be missing, so a red
rem test suite still produced shipping binaries (2026-12-12: the sidecar test_resolve_budget was
rem already red on HEAD and the exe was built anyway).
echo [3/6] go + web gates  (gofmt -l / go vet / go test / node --test)
for /f "delims=" %%f in ('gofmt -l . 2^>nul') do (
  echo BUILD FAILED: gofmt wants to rewrite %%f
  goto :err
)
"%GO%" vet ./... || goto :err
"%GO%" test ./... -count=1 -timeout 300s || goto :err
rem 前端单测：Go 测试管不到 web/js，门禁只能查字符串。这层真的把模块跑起来
rem 调一次函数（媒体地址、队列清理），红了就别出包。
call node --test web\test\core_urls.test.mjs web\test\queue_prune.test.mjs || goto :err

rem Stamp goes into the binary so index.html can ask for ?v=<appVersion>-<stamp>
rem and every rebuild busts the browser cache without hand-editing the version string.
for /f %%i in ('powershell -NoProfile -Command "Get-Date -Format yyyyMMdd-HHmm"') do set STAMP=%%i
if "%STAMP%"=="" set STAMP=dev
echo       build stamp: %STAMP%

echo [4/6] tingyu.exe  (windowsgui, no console window)
"%GO%" build -trimpath -ldflags "-s -w -X main.buildStamp=%STAMP% -H=windowsgui" -o tingyu.exe . || goto :err
echo [5/6] tingyu-console.exe  (debug, keeps stdout/stderr)
"%GO%" build -trimpath -ldflags "-s -w -X main.buildStamp=%STAMP%" -o tingyu-console.exe . || goto :err

echo [6/6] done
echo.
dir /b tingyu.exe tingyu-console.exe
exit /b 0

:err
echo BUILD FAILED
exit /b 1
