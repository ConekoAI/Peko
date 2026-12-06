; Included at the top of Tauri's NSIS installer script
; (`bundle.windows.nsis.installerHooks` in tauri.conf.json).

; Today's Windows UI fonts. NSIS's own picks are decades old: MS Shell Dlg
; by default, and SimSun, a bitmap serif, from its Chinese language file.
; Each language falls back to the default where its font is missing.
SetFont "Segoe UI" 9
SetFont /LANG=2052 "Microsoft YaHei UI" 9    ; SimpChinese
SetFont /LANG=1028 "Microsoft JhengHei UI" 9 ; TradChinese
SetFont /LANG=1041 "Yu Gothic UI" 9          ; Japanese
SetFont /LANG=1042 "Malgun Gothic" 9         ; Korean

; An update replaces the engine (`peko-daemon.exe`, the app's sidecar)
; along with the app. Tauri's installer closes only the app, and a quiet
; install that finds the engine's file still in use skips it without a
; word: the new app then runs the old engine and says it is too old.
; The app waits for its engine to exit before it starts the update, but
; an engine it didn't start (left behind by an app that crashed) is still
; running. So before copying: close whatever runs the engine from this
; folder, and if its file is somehow still in use, move it aside (Windows
; lets a running program's file be renamed) so the new one goes in.
; Only for updates: the app has already quit by then. An install by hand
; asks to close the app first, as before.
!macro NSIS_HOOK_PREINSTALL
  Delete "$INSTDIR\peko-daemon.exe.old"
  ${If} $UpdateMode = 1
  ${AndIf} ${FileExists} "$INSTDIR\peko-daemon.exe"
    !insertmacro RestartManager_ShutdownFile "$INSTDIR\peko-daemon.exe" $0
    ClearErrors
    FileOpen $0 "$INSTDIR\peko-daemon.exe" a
    ${If} ${Errors}
      Rename "$INSTDIR\peko-daemon.exe" "$INSTDIR\peko-daemon.exe.old"
    ${Else}
      FileClose $0
    ${EndIf}
  ${EndIf}
!macroend

; A moved-aside engine (see above) goes with the app, before the
; uninstaller removes the folder.
!macro NSIS_HOOK_PREUNINSTALL
  Delete "$INSTDIR\peko-daemon.exe.old"
!macroend
