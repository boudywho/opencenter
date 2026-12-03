;==============================================================================
;  OpenCenter -- Windows installer
;------------------------------------------------------------------------------
;  NSIS 3.08 / Modern UI 2
;
;  Build:   scripts/build-installer.sh
;  Manual:  makensis -V2 installer/opencenter.nsi   (from the repo root)
;
;  Notes:
;   * Both amd64 executables are bundled; runtime libraries come from Windows.
;   * Optional user-provided data and %APPDATA% are preserved on uninstall.
;==============================================================================

Unicode true

!define PRODUCT_NAME      "OpenCenter"
!define PRODUCT_VERSION   "1.2.3"
!define PRODUCT_PUBLISHER "boudywho"
!define PRODUCT_EXE       "opencenter.exe"
!define PRODUCT_COPYRIGHT "Copyright (C) 2026 boudywho"

; Stable application id for this product line (do not regenerate).
!define APP_ID            "{ffe82154-d8e8-4892-afcb-fc15d70f7b7f}"

!define UNINST_KEY        "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCT_NAME}"
!define RUN_KEY           "Software\Microsoft\Windows\CurrentVersion\Run"
!define CLI_EXE           "opencenter-cli.exe"
!define DIST_DIR          "..\dist"
!define LICENSE_FILE      "LICENSE.txt"

Name "${PRODUCT_NAME} ${PRODUCT_VERSION}"
OutFile "${DIST_DIR}\OpenCenter-${PRODUCT_VERSION}-setup.exe"
InstallDir "$PROGRAMFILES64\${PRODUCT_NAME}"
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
VIProductVersion "1.2.3.0"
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
!include "WinVer.nsh"
!include "x64.nsh"

!define MUI_ABORTWARNING
!define MUI_ICON                   "..\crates\opencenter\assets\open-dial.ico"
!define MUI_UNICON                 "..\crates\opencenter\assets\open-dial.ico"
!define MUI_FINISHPAGE_RUN          "$INSTDIR\${PRODUCT_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT     "Launch ${PRODUCT_NAME}"
!define MUI_STARTMENUPAGE_DEFAULTFOLDER  "${PRODUCT_NAME}"
!define MUI_STARTMENUPAGE_REGISTRY_ROOT     "HKLM"
!define MUI_STARTMENUPAGE_REGISTRY_KEY      "${UNINST_KEY}"
!define MUI_STARTMENUPAGE_REGISTRY_VALUENAME "StartMenuFolder"

; Start Menu folder chosen on the Start menu page.
Var StartMenuFolder

; Open existing files for write access without changing them. Check both before
; replacing or removing either, so a running CLI does not leave a mixed install.
!macro CheckProgramFile filename
  ${If} ${FileExists} "$INSTDIR\${filename}"
    System::Call 'kernel32::CreateFileW(w "$INSTDIR\${filename}", i 0x40000000, i 7, p 0, i 3, i 0x80, p 0) p .r0'
    ${If} $0 == -1
      MessageBox MB_OK|MB_ICONSTOP "Setup cannot access ${filename}. Close OpenCenter and the CLI, verify the install directory is writable, and retry." /SD IDOK
      SetErrorLevel 1
      Abort
    ${EndIf}
    System::Call 'kernel32::CloseHandle(p r0)'
  ${EndIf}
!macroend

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${LICENSE_FILE}"
!insertmacro MUI_PAGE_COMPONENTS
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

!if /FileExists "${DIST_DIR}\${CLI_EXE}"
!else
  !error "Payload not found: ${DIST_DIR}\${CLI_EXE} -- run scripts/build-installer.sh."
!endif

!if /FileExists "${LICENSE_FILE}"
!else
  !error "License file not found: ${LICENSE_FILE} (expected next to opencenter.nsi)."
!endif

;==============================================================================
;  Installer
;==============================================================================
Function .onInit
  ${IfNot} ${AtLeastWin10}
  ${OrIfNot} ${IsNativeAMD64}
    MessageBox MB_OK|MB_ICONSTOP "OpenCenter requires x64 Windows 10 or Windows 11 on an Intel or AMD PC." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  ; Keep the registry view used by existing installers.
  SetRegView 32
  SetShellVarContext all
  StrCpy $INSTDIR "$PROGRAMFILES64\${PRODUCT_NAME}"
  ReadRegStr $0 HKLM "${UNINST_KEY}" "InstallLocation"
  ${If} $0 != ""
  ${AndIf} $0 != $INSTDIR
    MessageBox MB_OK|MB_ICONSTOP "An older OpenCenter install was found outside Program Files. Back up files in that folder and remove the old install before running setup again." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  ; Never write an elevated payload through a junction or symbolic link.
  System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR") i .r0'
  ${If} $0 != -1
    IntOp $1 $0 & 0x400
    ${If} $1 != 0
      MessageBox MB_OK|MB_ICONSTOP "The OpenCenter installation directory is a link. Setup requires a regular directory in Program Files." /SD IDOK
      SetErrorLevel 1
      Abort
    ${EndIf}
  ${EndIf}
FunctionEnd

;------------------------------------------------------------------------------
; Core files (required, cannot be deselected)
;------------------------------------------------------------------------------
Section "!${PRODUCT_NAME} (required)" SecCore
  SectionIn RO

  !insertmacro CheckProgramFile "${PRODUCT_EXE}"
  !insertmacro CheckProgramFile "${CLI_EXE}"
  ClearErrors
  SetOutPath "$INSTDIR"
  SetOverwrite on
  File "${DIST_DIR}\${PRODUCT_EXE}"
  File "${DIST_DIR}\${CLI_EXE}"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONSTOP "OpenCenter could not write its program files. Close OpenCenter and the CLI, verify the install directory is writable, and retry." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}

  ; Older versions could register an ineffective Run value in either registry view.
  DeleteRegValue HKLM "${RUN_KEY}" "${PRODUCT_NAME}"
  SetRegView 64
  DeleteRegValue HKLM "${RUN_KEY}" "${PRODUCT_NAME}"
  SetRegView 32

  ; Add/Remove Programs entry
  ClearErrors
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
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONSTOP "Windows could not register OpenCenter in Apps & features." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
SectionEnd

; Optional explicit offline provisioning. The Rust CLI validates the exact bytes
; before registration and leaves any existing third-party schema alone.
Section -Schema
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/SCHEMA=" $1
  ${IfNot} ${Errors}
    DetailPrint "Checking the supplied MSI WMI schema..."
    nsExec::ExecToLog '"$INSTDIR\${CLI_EXE}" msi-schema install --apply "$1"'
    Pop $0
    ${If} $0 != 0
      MessageBox MB_OK|MB_ICONSTOP "OpenCenter was installed, but Windows could not register the supplied MSI WMI schema. See setup details, or run the msi-schema command in an administrator terminal." /SD IDOK
      SetErrorLevel 1
      Abort
    ${EndIf}
    MessageBox MB_OK|MB_ICONINFORMATION "The MSI WMI schema is configured. Restart Windows before checking for fan and performance controls." /SD IDOK
  ${EndIf}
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
; Component descriptions
;------------------------------------------------------------------------------
!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} \
    "The OpenCenter window and command-line tool. Required."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} \
    "Put an OpenCenter shortcut on the desktop."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecStartMenu} \
    "Add OpenCenter, the tray launcher and the uninstaller to the Start menu."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

;==============================================================================
;  Uninstaller
;==============================================================================
Function un.onInit
  SetRegView 32
  SetShellVarContext all
  ReadRegStr $0 HKLM "${UNINST_KEY}" "InstallLocation"
  ${If} $0 != "$PROGRAMFILES64\${PRODUCT_NAME}"
  ${OrIf} $INSTDIR != $0
    MessageBox MB_OK|MB_ICONSTOP "The OpenCenter installation directory could not be verified." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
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

; Remove legacy Run values and Add/Remove Programs registration.
Function un.RemoveRegistry
  DeleteRegValue HKLM "${RUN_KEY}" "${PRODUCT_NAME}"
  SetRegView 64
  DeleteRegValue HKLM "${RUN_KEY}" "${PRODUCT_NAME}"
  SetRegView 32
  DeleteRegKey  HKLM "${UNINST_KEY}"
FunctionEnd

Section "Uninstall"
  !insertmacro CheckProgramFile "${PRODUCT_EXE}"
  !insertmacro CheckProgramFile "${CLI_EXE}"
  ; Resolve a missing task versus an actual deletion failure through the same
  ; Task Scheduler implementation used by Settings and the CLI.
  IfFileExists "$INSTDIR\${CLI_EXE}" 0 task_done
  nsExec::ExecToLog '"$INSTDIR\${CLI_EXE}" autostart off'
  Pop $0
  ${If} $0 != 0
    MessageBox MB_OK|MB_ICONSTOP "OpenCenter could not remove its Windows logon task. See the setup details and retry." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  task_done:
  ClearErrors
  Delete "$INSTDIR\${PRODUCT_EXE}"
  Delete "$INSTDIR\${CLI_EXE}"
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONSTOP "OpenCenter could not remove its program files. Close OpenCenter (including the tray icon) and the CLI, then retry." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  Call un.RemoveShortcuts
  Call un.RemoveRegistry
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
SectionEnd
