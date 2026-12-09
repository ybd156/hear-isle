' Silent launcher for tingyu.
'
' This file only does one thing: hand off to start-tingyu.ps1 with a hidden
' window. The actual process creation lives in the PowerShell script, because
' ProcessStartInfo.UseShellExecute = $false is the only way to start a freshly
' rebuilt unsigned exe without the SmartScreen "unknown publisher" dialog.
'
' Double-click this file. Nothing appears; tingyu.exe runs in the background
' with no console window. Stop it with stop-tingyu.bat.
Option Explicit
Dim fso, sh, here, ps1, cmd

Set fso = CreateObject("Scripting.FileSystemObject")
Set sh  = CreateObject("WScript.Shell")

here = fso.GetParentFolderName(WScript.ScriptFullName)
ps1  = here & "\start-tingyu.ps1"

If Not fso.FileExists(ps1) Then
    MsgBox "start-tingyu.ps1 not found next to this script.", 16, "tingyu"
    WScript.Quit 1
End If

cmd = "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File """ & ps1 & """"
' 0 = hidden window, False = do not wait
sh.Run cmd, 0, False
