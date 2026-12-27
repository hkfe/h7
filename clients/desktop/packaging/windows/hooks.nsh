; What the installer and the uninstaller do besides tauri's own steps (its
; installer.nsi, which includes this file and inserts the hooks below).
;
; h7-server lives on when the window closes, and Windows lets nobody replace
; or delete a program that runs; tauri's steps close the app only. Both are
; found by their whole path, so another H7's server is left alone. What
; h7-server runs ends with it (server/h7-server/src/job.rs).

Var H7State  ; what H7Look found: "none", "running" or "denied"
Var H7App
Var H7Server
Var H7Words  ; what the question says is closed

; Whether the program at `path` runs. $0 to $3 are lost, as in tauri's own check.
!macro H7Look path
  StrCpy $H7State "none"
  !insertmacro RestartManager_StartSession $RestartManagerSession
  ${If} $RestartManagerSession != ""
    !insertmacro RestartManager_RegisterFile $RestartManagerSession "${path}"
    ${If} $0 = 0
      ; There is no room for a list, so a program that runs is "more data".
      System::Call 'RSTRTMGR::RmGetList(p $RestartManagerSession, *i .r1, *i .r2, p 0, *i .r3) i .r0'
      ${If} $0 = ${ERROR_MORE_DATA}
        StrCpy $H7State "running"
        ; It runs as administrator, or as another user.
        IntOp $3 $3 & ${RmRebootReasonPermissionDenied}
        ${If} $3 <> 0
          StrCpy $H7State "denied"
        ${EndIf}
      ${EndIf}
    ${EndIf}
    !insertmacro RestartManager_EndSession $RestartManagerSession
  ${EndIf}
!macroend

; Closes the program at `path`, and waits until it has ended.
!macro H7Close path
  !insertmacro RestartManager_StartSession $RestartManagerSession
  ${If} $RestartManagerSession != ""
    !insertmacro RestartManager_RegisterFile $RestartManagerSession "${path}"
    !insertmacro RestartManager_Shutdown $RestartManagerSession
    !insertmacro RestartManager_EndSession $RestartManagerSession
  ${EndIf}
!macroend

; Stops here: says why, in a window or on the console.
!macro H7Stop message
  ${If} ${Silent}
    !insertmacro WriteErrorToConsole "${message}$\n"
  ${EndIf}
  Abort "${message}"
!macroend

!macro StopH7
  !insertmacro H7Look "$INSTDIR\${MAINBINARYNAME}.exe"
  StrCpy $H7App $H7State
  !insertmacro H7Look "$INSTDIR\h7-server.exe"
  StrCpy $H7Server $H7State

  ${If} $H7App == "denied"
  ${OrIf} $H7Server == "denied"
    !insertmacro H7Stop "H7 or its server runs as administrator or as another user. Stop it there, then try again."
  ${EndIf}

  ${If} $H7App == "running"
  ${OrIf} $H7Server == "running"
    ; `/S` and `/P` ask nothing, as with tauri's own question.
    ${IfNot} ${Silent}
    ${AndIf} $PassiveMode <> 1
      ${If} $H7Server == "running"
        ; It outlives the window: often there is none to be seen.
        StrCpy $H7Words "H7 is running. To go on, its window and its server are closed."
        ${If} $H7App == "none"
          StrCpy $H7Words "H7's window is closed, but its server still runs in the background. To go on, the server is stopped."
        ${EndIf}
        ${If} ${Cmd} `MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "$H7Words$\n$\nThreads that are working stop, also those shown in a terminal. What they did so far is kept." IDCANCEL`
          !insertmacro H7Stop "H7 is still running, and was left as it is."
        ${EndIf}
      ${Else}
        ${If} ${Cmd} `MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "H7 is running. To go on, its window is closed." IDCANCEL`
          !insertmacro H7Stop "H7 is still running, and was left as it is."
        ${EndIf}
      ${EndIf}
    ${EndIf}

    ; The app first: it would start the server again.
    !insertmacro H7Close "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro H7Close "$INSTDIR\h7-server.exe"

    ; A silent installer passes over a file it cannot replace: the old
    ; server would stay beside the new app.
    !insertmacro H7Look "$INSTDIR\${MAINBINARYNAME}.exe"
    StrCpy $H7App $H7State
    !insertmacro H7Look "$INSTDIR\h7-server.exe"
    ${If} $H7App != "none"
    ${OrIf} $H7State != "none"
      !insertmacro H7Stop "H7 could not be closed. Close its window, end h7-server.exe in the Task Manager, then try again."
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro StopH7
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; The list of installed apps. winget goes by this name and the publisher,
  ; and "H7" by hkfe is the terminal H7 (packaging/winget).
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayName" "H7 Desktop"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro StopH7
!macroend

; tauri deletes the window's data once. The window's browser holds it, and
; ends a little after the window: this tries again for up to 10 seconds.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    ${For} $0 1 40
      ${IfNot} ${FileExists} "$LOCALAPPDATA\${BUNDLEID}\*.*"
        ${ExitFor}
      ${EndIf}
      Sleep 250
      RmDir /r "$LOCALAPPDATA\${BUNDLEID}"
    ${Next}
    ${If} ${FileExists} "$LOCALAPPDATA\${BUNDLEID}\*.*"
      ${If} ${Silent}
        !insertmacro WriteErrorToConsole "Some of H7's data is still in use: delete $LOCALAPPDATA\${BUNDLEID} yourself.$\n"
      ${Else}
        MessageBox MB_OK|MB_ICONEXCLAMATION "Some of H7's data is still in use. Delete this folder yourself:$\n$LOCALAPPDATA\${BUNDLEID}" /SD IDOK
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

; Over an older H7, tauri's page (pages\reinstall.nsh) has "Uninstall before
; installing" chosen, which takes the shortcuts away and asks about the data.
; Nothing here needs that, so "Do not uninstall" is chosen instead. In this
; hook because the page's variables are there by then; the window is not open yet.
!define MUI_CUSTOMFUNCTION_GUIINIT H7PreferUpdate
!macro NSIS_HOOK_PREFINISHPAGE
  Function H7PreferUpdate
    ReadRegStr $ExistingVersion SHCTX "${UNINSTKEY}" "DisplayVersion"
    ${If} $ExistingVersion != ""
      nsis_tauri_utils::SemverCompare "${VERSION}" $ExistingVersion
      Pop $VersionCompareResult
      ${If} $VersionCompareResult = 1
        StrCpy $ReinstallPageCheck 2
      ${EndIf}
    ${EndIf}
  FunctionEnd
!macroend
