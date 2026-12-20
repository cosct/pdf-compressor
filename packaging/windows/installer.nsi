; Standalone GPUI installer, compiled by xtask with exactly four inputs:
; makensis -DVERSION=1.0.0 -DPAYLOAD_DIR=<stage> -DOUTPUT_FILE=<setup.exe>
;          -DICON_FILE=<packaging/icons/icon.ico> packaging/windows/installer.nsi
; Payload: app.exe, binaries/pdf-compressor-cli.exe, LICENSE-APACHE.txt,
; LICENSE-LUCIDE.txt, optional LICENSE and THIRD-PARTY-NOTICES.md.
; No wildcard/recursive payload or old uninstaller.
;
; Updater compatibility: /P = unattended progress UI, /S = silent (NSIS),
; /UPDATE = retain the discovered install path and skip selection pages,
; /R = restart after success, /ARGS = the remaining raw app command line.
; Optional /PID=<decimal> must precede /ARGS. It is NOT the old /P flag.
; /D=<absolute install path> is NSIS's standard last-argument override.
Unicode true

!ifndef VERSION
  !error "Define VERSION"
!endif
!ifndef PAYLOAD_DIR
  !error "Define PAYLOAD_DIR"
!endif
!ifndef OUTPUT_FILE
  !error "Define OUTPUT_FILE"
!endif
!ifndef ICON_FILE
  !error "Define ICON_FILE"
!endif

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"
!include "${__FILEDIR__}\context-menu.nsh"

Name "PDF Compressor"
OutFile "${OUTPUT_FILE}"
InstallDir "$LOCALAPPDATA\PDF Compressor"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "PDF Compressor"
ShowInstDetails show
ShowUninstDetails show
VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=1033 "ProductName" "PDF Compressor"
VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "FileDescription" "PDF Compressor installer"
VIAddVersionKey /LANG=1033 "CompanyName" "cosct"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Copyright (c) cosct"

!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"
!define MUI_ABORTWARNING
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipSelectionPage
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipSelectionPage
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\app.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch PDF Compressor"
!define MUI_FINISHPAGE_RUN_FUNCTION LaunchApplication
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipFinishPage
!insertmacro MUI_PAGE_FINISH
!define MUI_PAGE_CUSTOMFUNCTION_PRE un.SkipSelectionPage
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!define MUI_PAGE_CUSTOMFUNCTION_PRE un.SkipSelectionPage
!insertmacro MUI_UNPAGE_FINISH
!insertmacro MUI_LANGUAGE "English"

Var Passive
Var Updating
Var Restart
Var LaunchArgs
Var RequestedPid
Var ExplicitDir
Var PowerShell
Var FailureMessage

!define PDFCOMPRESSOR_PAYLOAD_FLAGS ""
!if /FileExists "${PAYLOAD_DIR}\LICENSE"
  !define /redef PDFCOMPRESSOR_PAYLOAD_FLAGS "${PDFCOMPRESSOR_PAYLOAD_FLAGS} -WithLicense"
!endif
!if /FileExists "${PAYLOAD_DIR}\THIRD-PARTY-NOTICES.md"
  !define /redef PDFCOMPRESSOR_PAYLOAD_FLAGS "${PDFCOMPRESSOR_PAYLOAD_FLAGS} -WithNotices"
!endif

; Parse only installer tokens BEFORE /ARGS; flags in app arguments must not
; become installer options. Preserve the entire remaining Windows command
; line, including quoting and slash-prefixed application arguments.
!macro PDFCOMPRESSOR_PARSE_ARGUMENTS PREFIX
Function ${PREFIX}ParseArguments
  StrCpy $Passive 0
  StrCpy $Updating 0
  StrCpy $Restart 0
  StrCpy $LaunchArgs ""
  StrCpy $RequestedPid ""
  StrCpy $ExplicitDir 0
  ${GetParameters} $0
  StrLen $2 $0
  StrCpy $1 0
  nextToken:
    IntCmp $1 $2 done 0 done
    StrCpy $6 $0 1 $1
    StrCmp $6 " " skipSpace
    StrCmp $6 "$\t" skipSpace
    StrCpy $3 $1
    StrCpy $4 0
    StrCpy $5 0
  scanToken:
    IntCmp $1 $2 tokenDone 0 tokenDone
    StrCpy $6 $0 1 $1
    StrCmp $6 '\' slash
    StrCmp $6 '"' quote
    StrCpy $5 0
    StrCmp $4 0 0 advance
    StrCmp $6 " " tokenDone
    StrCmp $6 "$\t" tokenDone
    Goto advance
  slash:
    IntOp $5 $5 + 1
    Goto advance
  quote:
    IntOp $7 $5 & 1
    StrCmp $7 0 0 quoted
    IntOp $4 $4 ^ 1
  quoted:
    StrCpy $5 0
  advance:
    IntOp $1 $1 + 1
    Goto scanToken
  tokenDone:
    IntOp $7 $1 - $3
    StrCpy $8 $0 $7 $3
    StrCmp $8 "/ARGS" args
    StrCmp $8 "/P" passive
    StrCmp $8 "/UPDATE" update
    StrCmp $8 "/R" restart
    StrCpy $9 $8 5
    StrCmp $9 "/PID=" pid
    StrCpy $9 $8 3
    StrCmp $9 "/D=" explicit
    Goto nextToken
  passive:
    StrCpy $Passive 1
    SetAutoClose true
    Goto nextToken
  update:
    StrCpy $Updating 1
    Goto nextToken
  restart:
    StrCpy $Restart 1
    Goto nextToken
  pid:
    StrCpy $RequestedPid $8 "" 5
    StrCmp $RequestedPid "" invalidPid nextToken
  invalidPid:
    StrCpy $FailureMessage "Use /PID=<nonzero decimal process id>, before /ARGS."
    Call ${PREFIX}Fail
  explicit:
    ; NSIS /D= consumes the rest of the command line, with unquoted spaces.
    StrCpy $ExplicitDir 1
    Return
  args:
    StrCpy $LaunchArgs $0 "" $1
    Return
  skipSpace:
    IntOp $1 $1 + 1
    Goto nextToken
  done:
FunctionEnd
!macroend
!insertmacro PDFCOMPRESSOR_PARSE_ARGUMENTS ""
!insertmacro PDFCOMPRESSOR_PARSE_ARGUMENTS "un."

!macro PDFCOMPRESSOR_COMMON_FUNCTIONS PREFIX
Function ${PREFIX}Fail
  DetailPrint "$FailureMessage"
  ${If} $Passive == 0
  ${AndIfNot} ${Silent}
    MessageBox MB_OK|MB_ICONSTOP "$FailureMessage"
  ${EndIf}
  SetErrorLevel 1
  Quit
FunctionEnd

Function ${PREFIX}PrepareHelper
  SetShellVarContext current
  ; Fail instead of silently truncating updater /ARGS or an installation path
  ; when a compiler's NSIS string capacity is exceeded.
  System::Call 'kernel32::GetCommandLineW() p .r0'
  System::Call 'kernel32::lstrlenW(p r0) i .r1'
  ${If} $1 >= ${NSIS_MAX_STRLEN}
    StrCpy $FailureMessage "The installer command line exceeds this NSIS build's string capacity. Close the app and run the installer with fewer arguments."
    Call ${PREFIX}Fail
  ${EndIf}
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File /oname=safe-install.ps1 "${__FILEDIR__}\safe-install.ps1"
  StrCpy $PowerShell "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  ${If} ${RunningX64}
    SetRegView 64
    ${If} ${FileExists} "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
      StrCpy $PowerShell "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
    ${EndIf}
  ${EndIf}
  ${IfNot} ${FileExists} "$PowerShell"
    StrCpy $FailureMessage "Windows PowerShell 5.1 is required for safe installation."
    Call ${PREFIX}Fail
  ${EndIf}
FunctionEnd
!macroend
!insertmacro PDFCOMPRESSOR_COMMON_FUNCTIONS ""
!insertmacro PDFCOMPRESSOR_COMMON_FUNCTIONS "un."

!macro PDFCOMPRESSOR_RUN_HELPER PREFIX OPTIONS
  nsExec::ExecToStack /TIMEOUT=30000 '"$PowerShell" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\safe-install.ps1" ${OPTIONS}'
  Pop $0
  Pop $1
  ${If} $1 != ""
    DetailPrint "$1"
  ${EndIf}
  ${If} $0 != "0"
    StrCpy $FailureMessage "PDF Compressor could not complete a safe installation operation.$\r$\n$\r$\n$1$\r$\n$\r$\nNo unrelated process or user data will be removed."
    Call ${PREFIX}Fail
  ${EndIf}
!macroend

Function .onInit
  Call ParseArguments
  Call PrepareHelper
  ${If} $ExplicitDir == 0
    !insertmacro PDFCOMPRESSOR_RUN_HELPER "" '-Action Discover -ResultFile "$PLUGINSDIR\install-dir.txt"'
    FileOpen $0 "$PLUGINSDIR\install-dir.txt" r
    FileReadUTF16LE $0 $1
    FileClose $0
    StrCpy $1 $1 -2 ; helper always writes CRLF, including an empty result
    ${If} $1 != ""
      StrCpy $INSTDIR $1
    ${EndIf}
  ${EndIf}
  GetFullPathName $INSTDIR "$INSTDIR"
  StrCpy $0 $INSTDIR 1 -1
  ${If} $0 == '\'
    StrCpy $INSTDIR $INSTDIR -1
  ${EndIf}
  !insertmacro PDFCOMPRESSOR_RUN_HELPER "" '-Action Check -InstallDir "$INSTDIR"'
FunctionEnd

Function un.onInit
  Call un.ParseArguments
  Call un.PrepareHelper
  !insertmacro PDFCOMPRESSOR_RUN_HELPER "un." '-Action Check -RequireMarker -InstallDir "$INSTDIR"'
FunctionEnd

Function SkipSelectionPage
  ${If} $Passive == 1
  ${OrIf} $Updating == 1
    Abort
  ${EndIf}
FunctionEnd

Function SkipFinishPage
  ${If} $Passive == 1
  ${OrIf} $Restart == 1
    Abort
  ${EndIf}
FunctionEnd

Function un.SkipSelectionPage
  ${If} $Passive == 1
    Abort
  ${EndIf}
FunctionEnd

Function LaunchApplication
  SetOutPath "$INSTDIR"
  Exec '"$INSTDIR\app.exe" $LaunchArgs'
FunctionEnd

Function .onInstSuccess
  ${If} $Restart == 1
    Call LaunchApplication
  ${EndIf}
FunctionEnd

!macro PDFCOMPRESSOR_SET_INSTALL_OUTPATH DIRECTORY
  ClearErrors
  SetOutPath "${DIRECTORY}"
  ${If} ${Errors}
    StrCpy $FailureMessage "Could not create or access the application's installation directory."
    Call Fail
  ${EndIf}
!macroend

!macro PDFCOMPRESSOR_COPY_PAYLOAD SOURCE
  ClearErrors
  File "${SOURCE}"
  ${If} ${Errors}
    StrCpy $FailureMessage "Could not replace an application file. Close PDF Compressor and its CLI, then run this installer again."
    Call Fail
  ${EndIf}
!macroend

!macro PDFCOMPRESSOR_INSTALL
  !insertmacro PDFCOMPRESSOR_RUN_HELPER "" '-Action Check -InstallDir "$INSTDIR"'
  ${If} $RequestedPid != ""
    !insertmacro PDFCOMPRESSOR_RUN_HELPER "" '-Action Stop -InstallDir "$INSTDIR" -ProcessId "$RequestedPid"'
  ${EndIf}
  ; Wait briefly for an existing app/CLI (e.g. legacy /UPDATE without /PID=) to
  ; release its executable lock before overwriting files.
  !insertmacro PDFCOMPRESSOR_RUN_HELPER "" '-Action Wait -InstallDir "$INSTDIR"'
  ; Record the fixed, checked payload before replacing files, so a failed
  ; first installation is still safely uninstallable. No user data is claimed.
  !insertmacro PDFCOMPRESSOR_RUN_HELPER "" '-Action Prepare -InstallDir "$INSTDIR" -Version "${VERSION}" ${PDFCOMPRESSOR_PAYLOAD_FLAGS}'
  SetOverwrite on
  !insertmacro PDFCOMPRESSOR_SET_INSTALL_OUTPATH "$INSTDIR"
  ClearErrors
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ${If} ${Errors}
    StrCpy $FailureMessage "Could not write the application's uninstaller. Check the selected installation directory."
    Call Fail
  ${EndIf}
  !insertmacro PDFCOMPRESSOR_COPY_PAYLOAD "${PAYLOAD_DIR}\app.exe"
  !insertmacro PDFCOMPRESSOR_COPY_PAYLOAD "${PAYLOAD_DIR}\LICENSE-APACHE.txt"
  !insertmacro PDFCOMPRESSOR_COPY_PAYLOAD "${PAYLOAD_DIR}\LICENSE-LUCIDE.txt"
  !if /FileExists "${PAYLOAD_DIR}\LICENSE"
    !insertmacro PDFCOMPRESSOR_COPY_PAYLOAD "${PAYLOAD_DIR}\LICENSE"
  !endif
  !if /FileExists "${PAYLOAD_DIR}\THIRD-PARTY-NOTICES.md"
    !insertmacro PDFCOMPRESSOR_COPY_PAYLOAD "${PAYLOAD_DIR}\THIRD-PARTY-NOTICES.md"
  !endif
  !insertmacro PDFCOMPRESSOR_SET_INSTALL_OUTPATH "$INSTDIR\binaries"
  !insertmacro PDFCOMPRESSOR_COPY_PAYLOAD "${PAYLOAD_DIR}\binaries\pdf-compressor-cli.exe"
  !insertmacro PDFCOMPRESSOR_RUN_HELPER "" '-Action Install -InstallDir "$INSTDIR" -Version "${VERSION}"'
  !insertmacro PDFCOMPRESSOR_CLEAN_LEGACY_CONTEXT_MENU
  !insertmacro PDFCOMPRESSOR_INSTALL_CONTEXT_MENU
!macroend

!macro PDFCOMPRESSOR_UNINSTALL
  ${If} $RequestedPid != ""
    !insertmacro PDFCOMPRESSOR_RUN_HELPER "un." '-Action Stop -RequireMarker -InstallDir "$INSTDIR" -ProcessId "$RequestedPid"'
  ${EndIf}
  ; The helper deletes marker-owned payload files first and only removes
  ; shortcuts, the verified identifier key, uninstall.exe, and the marker once
  ; no payload file is locked. Remove Explorer context menu entries afterward so
  ; a failed uninstall while app.exe is running leaves all uninstall entry points intact.
  !insertmacro PDFCOMPRESSOR_RUN_HELPER "un." '-Action Uninstall -InstallDir "$INSTDIR"'
  !insertmacro PDFCOMPRESSOR_UNINSTALL_CONTEXT_MENU
  !insertmacro PDFCOMPRESSOR_CLEAN_LEGACY_CONTEXT_MENU
!macroend

Section "PDF Compressor" SEC_APP
  !insertmacro PDFCOMPRESSOR_INSTALL
SectionEnd

Section "Uninstall"
  !insertmacro PDFCOMPRESSOR_UNINSTALL
SectionEnd
