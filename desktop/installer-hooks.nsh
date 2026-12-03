; Reserve replacement for when neither installed executable is in use.
; Tauri's default check only handles the tray executable.
!macro CrossPointWaitUntilClosed
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  ${Do}
    StrCpy $4 0
    !insertmacro CrossPointCheckFile "$INSTDIR\crosspoint-reader-mcp.exe"
    !insertmacro CrossPointCheckFile "$INSTDIR\crosspoint-reader-tray.exe"
    ${If} $4 = 0
      ${ExitDo}
    ${EndIf}
    IfSilent 0 +3
      SetErrorLevel 2
      Abort
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Finish any reader operations, disconnect the MCP server from all AI clients, and exit CrossPoint Reader from the tray. Then select Retry." IDRETRY +2
      Abort
  ${Loop}
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
!macroend

!macro CrossPointCheckFile executable
  ${If} ${FileExists} "${executable}"
    !insertmacro RestartManager_StartSession $3
    ${If} $3 == ""
      StrCpy $4 1
    ${Else}
      !insertmacro RestartManager_RegisterFile $3 "${executable}"
      ${If} $0 = 0
        System::Call 'RSTRTMGR::RmGetList(p r3, *i .r1, *i .r2, p 0, *i 0) i .r0'
      ${EndIf}
      ${If} $0 <> 0
        StrCpy $4 1
      ${EndIf}
      !insertmacro RestartManager_EndSession $3
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro CrossPointWaitUntilClosed
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CrossPointWaitUntilClosed
!macroend
