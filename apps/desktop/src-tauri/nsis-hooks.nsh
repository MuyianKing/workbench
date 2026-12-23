; Uninstall clean-up for autostart.
; - The logon task created by the app (see src/commands.rs: set_autostart).
;   The task name must match AUTOSTART_TASK there.
; - The remote-assist Windows service "WorkbenchRemote" (see src/remote_service.rs: SERVICE_NAME):
;   stop then delete so the uninstaller can remove the exe.
; - Legacy Run registry values (elevated apps can no longer start from Run).
; nsExec keeps it silent; the uninstaller already runs elevated (perMachine).
!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec `"$SYSDIR\sc.exe" stop "WorkbenchRemote"`
  Pop $0
  nsExec::Exec `"$SYSDIR\sc.exe" delete "WorkbenchRemote"`
  Pop $0
  nsExec::Exec `"$SYSDIR\schtasks.exe" /Delete /TN "Workbench" /F`
  Pop $0
  DeleteRegValue HKLM "Software\Microsoft\Windows\CurrentVersion\Run" "Workbench"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Workbench"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "com.muyian.workbench"
!macroend
