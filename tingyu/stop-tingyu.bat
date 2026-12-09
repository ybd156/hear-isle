@echo off
rem Stop tingyu. Child processes (python sidecar / node / ffmpeg) are killed by the
rem job object when the main process exits, so no extra cleanup is needed here.
taskkill /IM tingyu.exe /F >nul 2>&1
if errorlevel 1 (
  echo tingyu.exe is not running
) else (
  echo stopped: tingyu.exe and all child processes
)
