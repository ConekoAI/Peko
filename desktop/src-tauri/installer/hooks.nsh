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
