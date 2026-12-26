' Start.vbs - normal launcher: opens the desktop version (a window, no port). ASCII only.
' The exe sits next to this file (ActualsDashboard.exe, or the renamed exe). No Python is needed.
' Backup: start.bat opens the browser version (127.0.0.1) with a console for logs.
Option Explicit
Dim fso, sh, root, exe, f
Set fso = CreateObject("Scripting.FileSystemObject")
Set sh = CreateObject("WScript.Shell")
root = fso.GetParentFolderName(WScript.ScriptFullName)
exe = ""
If fso.FileExists(root & "\ActualsDashboard.exe") Then
  exe = root & "\ActualsDashboard.exe"
Else
  For Each f In fso.GetFolder(root).Files
    If LCase(fso.GetExtensionName(f.Name)) = "exe" And exe = "" Then exe = f.Path
  Next
End If
If exe = "" Then
  MsgBox "The tool exe was not found in " & root, 16, "Actuals Dashboard"
  WScript.Quit 2
End If
sh.CurrentDirectory = root
On Error Resume Next
sh.Run Chr(34) & exe & Chr(34), 1, False
If Err.Number <> 0 Then
  MsgBox "The tool could not be started: " & exe & vbCrLf & Err.Description, 16, "Actuals Dashboard"
End If
