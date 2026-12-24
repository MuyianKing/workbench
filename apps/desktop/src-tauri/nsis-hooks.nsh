; Install / uninstall hooks for autostart.
; - The logon task created by the app (see src/commands.rs: set_autostart).
;   The task name must match AUTOSTART_TASK there.
; - The remote-assist Windows service "WorkbenchRemote" (see src/remote_service.rs: SERVICE_NAME):
;   its supervisor always keeps a headless workbench.exe (`--remote-host`) running in the console
;   session. Restart Manager cannot shut down those SYSTEM processes, so an upgrade over the
;   installed app fails with "无法终止 Workbench" even after the user closed the main window.
;   Stop the service before the installer's CheckIfAppIsRunning (which runs right after
;   NSIS_HOOK_PREINSTALL) and start it again once the new files are in place.
;   `net stop` blocks until the service has stopped (its supervisor then ends the headless host);
;   `sc stop` returns while the service is still STOP_PENDING and the exe stays locked.
;   Uninstall stops it the same way, then deletes it so the uninstaller can remove the exe.
; - Legacy Run registry values (elevated apps can no longer start from Run).
; - Explorer file context menu "发送到远程": static verb under HKLM\Software\Classes\*\shell,
;   Player multi-select so one invocation gets every selected file (the running app's single-instance
;   callback handles --send-remote; a fresh launch with that flag only shows a message and exits).
; nsExec keeps it silent; the installer / uninstaller already run elevated (perMachine).
!macro NSIS_HOOK_PREINSTALL
  nsExec::Exec `"$SYSDIR\net.exe" stop "WorkbenchRemote" /Y`
  Pop $0
  ; net stop returns when the SCM reports STOPPED, the service process exits right after;
  ; wait a moment so the exe is no longer locked before Restart Manager / file copy.
  Sleep 500
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Restore the service stopped by PREINSTALL (no-op if autostart never installed it).
  nsExec::Exec `"$SYSDIR\sc.exe" start "WorkbenchRemote"`
  Pop $0
  ; File context menu "发送到远程" (32-bit NSIS writes to WOW6432Node unless SetRegView 64).
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}
  WriteRegStr HKLM "Software\Classes\*\shell\WorkbenchSendRemote" "" "发送到远程"
  WriteRegStr HKLM "Software\Classes\*\shell\WorkbenchSendRemote" "Icon" '"$INSTDIR\workbench.exe",0'
  WriteRegStr HKLM "Software\Classes\*\shell\WorkbenchSendRemote" "MultiSelectModel" "Player"
  WriteRegStr HKLM "Software\Classes\*\shell\WorkbenchSendRemote\command" "" '"$INSTDIR\workbench.exe" --send-remote "%1"'
  ${If} ${RunningX64}
    SetRegView 32
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec `"$SYSDIR\net.exe" stop "WorkbenchRemote" /Y`
  Pop $0
  Sleep 500
  nsExec::Exec `"$SYSDIR\sc.exe" delete "WorkbenchRemote"`
  Pop $0
  nsExec::Exec `"$SYSDIR\schtasks.exe" /Delete /TN "Workbench" /F`
  Pop $0
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}
  DeleteRegKey HKLM "Software\Classes\*\shell\WorkbenchSendRemote"
  ${If} ${RunningX64}
    SetRegView 32
  ${EndIf}
  DeleteRegValue HKLM "Software\Microsoft\Windows\CurrentVersion\Run" "Workbench"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Workbench"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "com.muyian.workbench"
!macroend
