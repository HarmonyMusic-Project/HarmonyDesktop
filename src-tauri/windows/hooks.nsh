; Installer hooks. Harmony 3 replaces Harmony 2, the Electron build: its installer registered itself under this key
; (electron-builder derives it from the app id, so it is the same on every machine).
!define OLD_HARMONY_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\1e5138b1-cfe7-59c5-8911-5b75fb15d6b1"

!macro NSIS_HOOK_PREINSTALL
  ReadRegStr $R0 HKCU "${OLD_HARMONY_KEY}" "UninstallString"
  ${If} $R0 != ""
    ; Run the old uninstaller and wait for it (_?= keeps it from copying itself away and returning at once), so it has
    ; finished with the shortcuts and the harmony:// registration before this installer writes its own.
    StrCpy $R1 "$LOCALAPPDATA\Programs\harmony"
    ExecWait '$R0 /S _?=$R1'
    Delete "$R1\Uninstall Harmony.exe"
    RMDir "$R1"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Harmony 2's updater runs this installer silently with --updated and expects the app to start afterwards.
  ${GetOptions} $CMDLINE "--updated" $R2
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\${MAINBINARYNAME}.exe"'
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
!macroend
