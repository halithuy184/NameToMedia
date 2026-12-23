; 0.2.0 ve öncesi yalnızca kullanıcıya özel (AppData) kuruluyordu.
; Program Files'a geçerken eski kopya kaldırılır; ayarlar ve indirilenler korunur.
!macro NSIS_HOOK_PREINSTALL
  ReadRegStr $R0 HKCU "${UNINSTKEY}" "InstallLocation"
  ReadRegStr $R1 HKCU "${UNINSTKEY}" "UninstallString"
  ${If} $R0 != ""
  ${AndIf} $R1 != ""
    StrCpy $R2 $R0 1
    ${If} $R2 == '"'
      StrCpy $R0 $R0 -1 1
    ${EndIf}
    ${If} $R0 != $INSTDIR
    ${AndIf} ${FileExists} "$R0\uninstall.exe"
      DetailPrint "Eski sürüm kaldırılıyor"
      ExecWait '$R1 /S _?=$R0'
      Delete "$R0\uninstall.exe"
      RMDir "$R0"
    ${EndIf}
  ${EndIf}
!macroend
