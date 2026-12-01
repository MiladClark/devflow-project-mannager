; DevFlow Manager — NSIS installer hooks (Tauri `bundle.windows.nsis.installerHooks`).
;
; Upgrade path from the Electron build (<= 0.1.30). That build was a per-user,
; one-click electron-builder install in %LOCALAPPDATA%\Programs\devflow-manager,
; and its updater (electron-updater) runs THIS installer as:
;     DevFlow-Manager-Setup-x.y.z.exe --updated /S --force-run
; Without these hooks the old copy would stay installed next to the new one,
; keep its Windows-startup entry, find the update again on its next launch and
; reinstall it forever, and the app would not reopen after the update.
;
; User data in %APPDATA%\DevFlow Manager is kept: that build was configured with
; deleteAppDataOnUninstall: false, and this app reads the same folder.

!macro NSIS_HOOK_PREINSTALL
  Push $R8
  Push $R9
  StrCpy $R9 "$LOCALAPPDATA\Programs\devflow-manager"
  StrCpy $R8 "$R9\Uninstall DevFlow Manager.exe"
  IfFileExists "$R8" 0 devflow_legacy_done
    DetailPrint "Removing the previous DevFlow Manager (Electron) — your projects and settings are kept"
    ; `_?=` runs the uninstaller in place and WAITS (no self-copy to %TEMP%), so
    ; it cannot delete the shortcuts this installer creates afterwards.
    ExecWait '"$R8" /S _?=$R9'
    ; with `_?=` the uninstaller leaves itself (and its folder) behind
    Delete "$R8"
    RMDir /r "$R9"
    ; Electron registered launch-at-login under its AppUserModelID; this app
    ; re-applies its own entry from the saved settings on first start.
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "com.devtune.devflowmanager"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "electron.app.DevFlow Manager"
  devflow_legacy_done:
  Pop $R9
  Pop $R8
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; electron-updater passes --force-run (Tauri's own updater uses /R, which the
  ; template already handles) — reopen the app so the update is seamless.
  Push $R7
  ClearErrors
  ${GetOptions} $CMDLINE "--force-run" $R7
  IfErrors devflow_no_force_run 0
    nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" ""
  devflow_no_force_run:
  Pop $R7
!macroend
