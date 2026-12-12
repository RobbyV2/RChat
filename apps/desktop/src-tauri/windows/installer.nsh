!include "FileFunc.nsh"
!include "LogicLib.nsh"

; Upgrades invoke the previous uninstaller with /UPDATE. A final uninstall only
; owns this user's Run value when the command still names this installation.
!macro NSIS_HOOK_POSTUNINSTALL
  Push $0
  Push $1
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/UPDATE" $1
  ${If} ${Errors}
    ClearErrors
    ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "RChat"
    ${If} $0 == '"$INSTDIR\rchat.exe" --autostart'
    ${OrIf} $0 == '$INSTDIR\rchat.exe --hidden'
      DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "RChat"
    ${EndIf}
  ${EndIf}
  ClearErrors
  Pop $1
  Pop $0
!macroend
