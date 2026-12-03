;==============================================================================
;  OpenCenter 1.1.2 -- Windows installer
;------------------------------------------------------------------------------
;  NSIS 3.08 / Modern UI 2
;
;  Build:   scripts/build-installer.sh
;  Manual:  makensis -V2 installer/opencenter.nsi   (from the repo root)
;
;  Output:  dist/OpenCenter-1.1.0-setup.exe
;
;  Notes:
;   * ANSI build (Unicode false) on purpose: the payload is a portable
;     x86_64 executable with English-only UI, and it keeps the installer
;     header readable by `strings -a` during packaging checks.
;   * Fan.txt is optional. It is packed only when it exists at compile time
;     (!if /FileExists) and it never overwrites a user-supplied copy.
;   * %APPDATA%\OpenCenter is NEVER touched by the uninstaller.
;==============================================================================

Unicode false

!define PRODUCT_NAME      "OpenCenter"
!define PRODUCT_VERSION   "1.1.2"
!define PRODUCT_PUBLISHER "boudywho"
!define PRODUCT_EXE       "opencenter.exe"
!define PRODUCT_COPYRIGHT "Copyright (C) 2026 boudywho"

; Stable application id for this product line (do not regenerate).
!define APP_ID            "{ffe82154-d8e8-4892-afcb-fc15d70f7b7f}"

!define UNINST_KEY        "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCT_NAME}"
!define RUN_KEY           "Software\Microsoft\Windows\CurrentVersion\Run"
!define TASK_NAME         "OpenCenter"
!define CLI_EXE           "opencenter-cli.exe"
!define DIST_DIR          "..\dist"
!define LICENSE_FILE      "LICENSE.txt"

Name "${PRODUCT_NAME} ${PRODUCT_VERSION}"
OutFile "${DIST_DIR}\OpenCenter-${PRODUCT_VERSION}-setup.exe"
InstallDir "$PROGRAMFILES64\${PRODUCT_NAME}"
InstallDirRegKey HKLM "${UNINST_KEY}" "InstallLocation"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
SetCompressorDictSize 64
CRCCheck on
BrandingText "${PRODUCT_NAME} ${PRODUCT_VERSION} - offline MSI hardware controls"
ShowInstDetails show
ShowUninstDetails show

;------------------------------------------------------------------------------
; Version resource (installer and uninstaller)
;------------------------------------------------------------------------------
VIProductVersion "1.1.2.0"
VIAddVersionKey /LANG=1033 "ProductName"     "${PRODUCT_NAME}"
VIAddVersionKey /LANG=1033 "CompanyName"     "${PRODUCT_PUBLISHER}"
VIAddVersionKey /LANG=1033 "FileDescription" "${PRODUCT_NAME} Setup - offline MSI hardware controls"
VIAddVersionKey /LANG=1033 "FileVersion"     "${PRODUCT_VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright"  "${PRODUCT_COPYRIGHT}"

;------------------------------------------------------------------------------
; Modern UI 2 configuration
;------------------------------------------------------------------------------
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"

!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN          "$INSTDIR\${PRODUCT_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT     "Launch ${PRODUCT_NAME}"
!define MUI_STARTMENUPAGE_DEFAULTFOLDER  "${PRODUCT_NAME}"
!define MUI_STARTMENUPAGE_REGISTRY_ROOT     "HKLM"
!define MUI_STARTMENUPAGE_REGISTRY_KEY      "${UNINST_KEY}"
!define MUI_STARTMENUPAGE_REGISTRY_VALUENAME "StartMenuFolder"

; Start Menu folder chosen on the Start menu page.
Var StartMenuFolder

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${LICENSE_FILE}"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_STARTMENU Application $StartMenuFolder
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

;------------------------------------------------------------------------------
; Compile-time payload checks -- fail early with a usable message.
;------------------------------------------------------------------------------
!if /FileExists "${DIST_DIR}\${PRODUCT_EXE}"
!else
  !error "Payload not found: ${DIST_DIR}\${PRODUCT_EXE} -- run scripts/build-installer.sh (or cargo build --release --target x86_64-pc-windows-gnu --features gui)."
!endif

!if /FileExists "${LICENSE_FILE}"
!else
  !error "License file not found: ${LICENSE_FILE} (expected next to opencenter.nsi)."
!endif

; Fan.txt is optional. `!if /FileExists` makes a missing file a non-event, and
; reading the table at compile time lets us skip a zero-byte placeholder too --
; `!define /file` is used as an emptiness probe only and is undefined again.
!if /FileExists "${DIST_DIR}\Fan.txt"
  !define /file FAN_TXT_PEEK "${DIST_DIR}\Fan.txt"
  !if "${FAN_TXT_PEEK}" != ""
    !define FAN_TXT_AVAILABLE
  !endif
  !undef FAN_TXT_PEEK
!endif

;==============================================================================
;  Installer
;==============================================================================
Function .onInit
  ; HKLM autostart + per-machine shortcuts: always the machine context.
  SetShellVarContext all
  ; /S (silent) and /D= are handled natively by NSIS; nothing to do here.
FunctionEnd

;------------------------------------------------------------------------------
; Core files (required, cannot be deselected)
;------------------------------------------------------------------------------
Section "!${PRODUCT_NAME} (required)" SecCore
  SectionIn RO

  SetOutPath "$INSTDIR"
  SetOverwrite on
  File "${DIST_DIR}\${PRODUCT_EXE}"

  ; The console front end (same code, plain stdout). Optional because the window is
  ; the product; it is only added by the component below.
  File /nonfatal "${DIST_DIR}\${CLI_EXE}"

  ; Optional vendor table: packed only when it exists at build time and only
  ; when it is non-empty (an empty table is useless -- the app would parse zero
  ; model rows either way). It never replaces a Fan.txt the user put there.
  !ifdef FAN_TXT_AVAILABLE
    SetOverwrite off
    File "${DIST_DIR}\Fan.txt"
    SetOverwrite on
  !endif

  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Upgrades: drop whatever an older version registered (1.0.0 used a Run-key
  ; value), so unticking the autostart component really leaves nothing behind.
  DeleteRegValue HKLM "${RUN_KEY}" "${PRODUCT_NAME}"
  nsExec::Exec 'schtasks /Delete /TN "${TASK_NAME}" /F'
  Pop $0

  ; Add/Remove Programs entry
  WriteRegStr   HKLM "${UNINST_KEY}" "DisplayName"          "${PRODUCT_NAME}"
  WriteRegStr   HKLM "${UNINST_KEY}" "DisplayVersion"       "${PRODUCT_VERSION}"
  WriteRegStr   HKLM "${UNINST_KEY}" "Publisher"            "${PRODUCT_PUBLISHER}"
  WriteRegStr   HKLM "${UNINST_KEY}" "DisplayIcon"          "$INSTDIR\${PRODUCT_EXE}"
  WriteRegStr   HKLM "${UNINST_KEY}" "UninstallString"      '"$INSTDIR\uninstall.exe"'
  WriteRegStr   HKLM "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr   HKLM "${UNINST_KEY}" "InstallLocation"      "$INSTDIR"
  WriteRegStr   HKLM "${UNINST_KEY}" "AppId"                "${APP_ID}"
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoModify"             1
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoRepair"             1
SectionEnd

;------------------------------------------------------------------------------
; Desktop shortcut
;------------------------------------------------------------------------------
; The CLI binary is installed with the core package (one extra 380 KiB file, no
; shortcuts, no PATH entry). It is documented in the README as optional tooling.

Section "Desktop shortcut" SecDesktop
  SetShellVarContext all
  CreateShortCut "$DESKTOP\${PRODUCT_NAME}.lnk" "$INSTDIR\${PRODUCT_EXE}" "" \
                 "$INSTDIR\${PRODUCT_EXE}" 0 SW_SHOWNORMAL "" \
                 "Offline MSI hardware controls"
SectionEnd

;------------------------------------------------------------------------------
; Start menu shortcuts (folder name comes from the Start Menu page)
;------------------------------------------------------------------------------
Section "Start Menu shortcuts" SecStartMenu
  SetShellVarContext all
  !insertmacro MUI_STARTMENU_WRITE_BEGIN Application
    CreateDirectory "$SMPROGRAMS\$StartMenuFolder"
    CreateShortCut "$SMPROGRAMS\$StartMenuFolder\${PRODUCT_NAME}.lnk" \
                   "$INSTDIR\${PRODUCT_EXE}" "" "$INSTDIR\${PRODUCT_EXE}" 0 \
                   SW_SHOWNORMAL "" "Offline MSI hardware controls"
    CreateShortCut "$SMPROGRAMS\$StartMenuFolder\${PRODUCT_NAME} (tray).lnk" \
                   "$INSTDIR\${PRODUCT_EXE}" "--minimized"
    CreateShortCut "$SMPROGRAMS\$StartMenuFolder\Uninstall ${PRODUCT_NAME}.lnk" \
                   "$INSTDIR\uninstall.exe"
  !insertmacro MUI_STARTMENU_WRITE_END
SectionEnd

;------------------------------------------------------------------------------
; Autostart (default ON, but a component so it can be unticked / silent-skipped)
;   HKLM\...\Run  OpenCenter = "<install dir>\opencenter.exe" --minimized
; The app additionally has its OWN per-user toggle (HKCU) in Settings; the two
; are independent (documented in installer/README.md).
;------------------------------------------------------------------------------
Section "Start ${PRODUCT_NAME} when Windows starts" SecAutostart
  ; A Run-key entry would launch the app with a filtered token, and the ACPI WMI
  ; methods need administrator. A logon task with RunLevel=Highest starts it elevated
  ; with no UAC prompt — the same effect MSI gets from its SYSTEM service, without
  ; installing a service.
  DetailPrint "Registering the logon task..."
  nsExec::ExecToLog 'schtasks /Create /TN "${TASK_NAME}" /TR "\"$INSTDIR\${PRODUCT_EXE}\" --minimized" /SC ONLOGON /RL HIGHEST /F'
  Pop $0
  ${If} $0 != 0
    DetailPrint "schtasks returned $0 - falling back to the Run key (UAC prompt at logon)."
    WriteRegStr HKLM "${RUN_KEY}" "${PRODUCT_NAME}" '"$INSTDIR\${PRODUCT_EXE}" --minimized'
  ${EndIf}
SectionEnd

;------------------------------------------------------------------------------
; Component descriptions
;------------------------------------------------------------------------------
!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} \
    "The OpenCenter program itself (opencenter.exe). Required."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} \
    "Put an OpenCenter shortcut on the desktop."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecStartMenu} \
    "Add OpenCenter, the tray launcher and the uninstaller to the Start menu."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecAutostart} \
    "Add OpenCenter to the machine-wide autostart (HKLM Run key) and start it minimized in the notification area at every logon. The app itself also has a separate per-user toggle in its Settings panel."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

;==============================================================================
;  Uninstaller
;==============================================================================
Function un.onInit
  SetShellVarContext all
FunctionEnd

; Kill a running instance. Failure is never fatal:
;   taskkill returns 0 when killed, 128 when the process was not running,
;   and other codes for access problems -- all are ignored on purpose.
Function un.KillApp
  DetailPrint "Stopping running ${PRODUCT_NAME} instance..."
  nsExec::Exec 'taskkill /IM ${PRODUCT_EXE} /F'
  Pop $0
  ; $0 intentionally unchecked (128 = not running)
FunctionEnd

; Desktop + Start menu shortcuts (folder name read back from the install).
Function un.RemoveShortcuts
  SetShellVarContext all
  Delete "$DESKTOP\${PRODUCT_NAME}.lnk"

  !insertmacro MUI_STARTMENU_GETFOLDER Application $0
  StrCmp $0 "" 0 +2
    StrCpy $0 "${PRODUCT_NAME}"
  Delete "$SMPROGRAMS\$0\${PRODUCT_NAME}.lnk"
  Delete "$SMPROGRAMS\$0\${PRODUCT_NAME} (tray).lnk"
  Delete "$SMPROGRAMS\$0\Uninstall ${PRODUCT_NAME}.lnk"
  RMDir "$SMPROGRAMS\$0"
FunctionEnd

; Autostart value + Add/Remove Programs registration.
Function un.RemoveRegistry
  DeleteRegValue HKLM "${RUN_KEY}" "${PRODUCT_NAME}"
  DetailPrint "Removing the logon task..."
  nsExec::Exec 'schtasks /Delete /TN "${TASK_NAME}" /F'
  Pop $0
  DeleteRegKey  HKLM "${UNINST_KEY}"
FunctionEnd

; Full non-interactive removal: used for `uninstall.exe /S` and for the
; Add/Remove Programs "quiet" path. Never removes %APPDATA%\OpenCenter.
Function un.SilentUninstall
  Call un.KillApp
  Call un.RemoveShortcuts
  Call un.RemoveRegistry
  RMDir /r "$INSTDIR"
FunctionEnd

Section "Uninstall"
  ${If} ${Silent}
    Call un.SilentUninstall
  ${Else}
    Call un.KillApp
    DetailPrint "Removing program files..."
    RMDir /r "$INSTDIR"
    DetailPrint "Removing shortcuts..."
    Call un.RemoveShortcuts
    Call un.RemoveRegistry
  ${EndIf}
  ; %APPDATA%\OpenCenter\settings.ini and the app's own HKCU preferences are
  ; user data and are preserved on purpose.
SectionEnd
