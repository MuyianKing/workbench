; Uninstall clean-up for autostart.
; - The logon task created by the app (see src/commands.rs: set_autostart).
;   The task name must match AUTOSTART_TASK there.
; - Legacy Run registry values (elevated apps can no longer start from Run).
; nsExec keeps it silent; the uninstaller already runs elevated (perMachine).
!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec `"$SYSDIR\schtasks.exe" /Delete /TN "Workbench" /F`
  Pop $0
  DeleteRegValue HKLM "Software\Microsoft\Windows\CurrentVersion\Run" "Workbench"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Workbench"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "com.muyian.workbench"
!macroend
