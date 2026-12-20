; PDF Compressor's own NSIS macros; no generated installer or hook contract.
; Current-user Explorer PDF submenu. Never change the default PDF open verb.
!ifndef PDFCOMPRESSOR_CONTEXT_MENU_INCLUDED
!define PDFCOMPRESSOR_CONTEXT_MENU_INCLUDED

!define PDFCOMPRESSOR_MENU_KEY "Software\Classes\SystemFileAssociations\.pdf\shell\PDFCompressor"

!macro PDFCOMPRESSOR_INSTALL_CONTEXT_MENU
  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}" "MUIVerb" "Compress with PDF Compressor"
  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}" "Icon" "$INSTDIR\app.exe,0"
  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}" "SubCommands" ""
  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}" "PDFCompressorOwner" "com.cosct.pdfcompressor"
  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}" "PDFCompressorInstallDir" "$INSTDIR"

  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}\shell\settings" "MUIVerb" "App settings"
  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}\shell\settings\command" "" '"$INSTDIR\binaries\pdf-compressor-cli.exe" quick "%1"'
  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}\shell\maximum" "MUIVerb" "Maximum shrink"
  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}\shell\maximum\command" "" '"$INSTDIR\binaries\pdf-compressor-cli.exe" quick --preset maximum "%1"'
  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}\shell\fiveMb" "MUIVerb" "Under 5 MB"
  WriteRegStr HKCU "${PDFCOMPRESSOR_MENU_KEY}\shell\fiveMb\command" "" '"$INSTDIR\binaries\pdf-compressor-cli.exe" quick --target-size 5MB "%1"'
!macroend

; Remove individual owned values, not a whole subtree with possible additions
; from another program. Both command and installation path must still match.
!macro PDFCOMPRESSOR_REMOVE_VERB KEY VERB LABEL COMMAND
  ReadRegStr $0 HKCU "${KEY}\shell\${VERB}\command" ""
  ${If} $0 == '${COMMAND}'
    DeleteRegValue HKCU "${KEY}\shell\${VERB}\command" ""
    DeleteRegKey /ifempty HKCU "${KEY}\shell\${VERB}\command"
    ReadRegStr $0 HKCU "${KEY}\shell\${VERB}" "MUIVerb"
    ${If} $0 == "${LABEL}"
      DeleteRegValue HKCU "${KEY}\shell\${VERB}" "MUIVerb"
    ${EndIf}
    DeleteRegKey /ifempty HKCU "${KEY}\shell\${VERB}"
  ${EndIf}
!macroend

!macro PDFCOMPRESSOR_REMOVE_MENU KEY
  ReadRegStr $0 HKCU "${KEY}" "Icon"
  ${If} $0 == "$INSTDIR\app.exe,0"
    !insertmacro PDFCOMPRESSOR_REMOVE_VERB "${KEY}" "settings" "App settings" '"$INSTDIR\binaries\pdf-compressor-cli.exe" quick "%1"'
    !insertmacro PDFCOMPRESSOR_REMOVE_VERB "${KEY}" "maximum" "Maximum shrink" '"$INSTDIR\binaries\pdf-compressor-cli.exe" quick --preset maximum "%1"'
    !insertmacro PDFCOMPRESSOR_REMOVE_VERB "${KEY}" "fiveMb" "Under 5 MB" '"$INSTDIR\binaries\pdf-compressor-cli.exe" quick --target-size 5MB "%1"'
    DeleteRegKey /ifempty HKCU "${KEY}\shell"
    ; Leave a populated submenu visible if another program added children.
    EnumRegKey $0 HKCU "${KEY}\shell" 0
    ${If} $0 == ""
      ReadRegStr $0 HKCU "${KEY}" "MUIVerb"
      ${If} $0 == "Compress with PDF Compressor"
        DeleteRegValue HKCU "${KEY}" "MUIVerb"
      ${EndIf}
      ReadRegStr $0 HKCU "${KEY}" "SubCommands"
      ${If} $0 == ""
        DeleteRegValue HKCU "${KEY}" "SubCommands"
      ${EndIf}
      DeleteRegValue HKCU "${KEY}" "Icon"
      ReadRegStr $0 HKCU "${KEY}" "PDFCompressorOwner"
      ReadRegStr $1 HKCU "${KEY}" "PDFCompressorInstallDir"
      ${If} $0 == "com.cosct.pdfcompressor"
      ${AndIf} $1 == "$INSTDIR"
        DeleteRegValue HKCU "${KEY}" "PDFCompressorOwner"
        DeleteRegValue HKCU "${KEY}" "PDFCompressorInstallDir"
      ${EndIf}
      DeleteRegKey /ifempty HKCU "${KEY}"
    ${EndIf}
  ${EndIf}
!macroend

!macro PDFCOMPRESSOR_UNINSTALL_CONTEXT_MENU
  ReadRegStr $0 HKCU "${PDFCOMPRESSOR_MENU_KEY}" "PDFCompressorOwner"
  ReadRegStr $1 HKCU "${PDFCOMPRESSOR_MENU_KEY}" "PDFCompressorInstallDir"
  ${If} $0 == "com.cosct.pdfcompressor"
  ${AndIf} $1 == "$INSTDIR"
    !insertmacro PDFCOMPRESSOR_REMOVE_MENU "${PDFCOMPRESSOR_MENU_KEY}"
  ${EndIf}
!macroend

; Older hooks used SHCTX without the Software\Classes prefix. Only remove
; their exact app.exe/CLI commands; do not guess an old uninstall key.
!macro PDFCOMPRESSOR_CLEAN_LEGACY_CONTEXT_MENU
  ReadRegStr $0 HKCU "SystemFileAssociations\.pdf\shell\PDFCompressor" "MUIVerb"
  ReadRegStr $1 HKCU "SystemFileAssociations\.pdf\shell\PDFCompressor\shell\settings\command" ""
  ReadRegStr $2 HKCU "SystemFileAssociations\.pdf\shell\PDFCompressor\shell\maximum\command" ""
  ReadRegStr $3 HKCU "SystemFileAssociations\.pdf\shell\PDFCompressor\shell\fiveMb\command" ""
  ${If} $0 == "Compress with PDF Compressor"
  ${AndIf} $1 == '"$INSTDIR\binaries\pdf-compressor-cli.exe" quick "%1"'
  ${AndIf} $2 == '"$INSTDIR\binaries\pdf-compressor-cli.exe" quick --preset maximum "%1"'
  ${AndIf} $3 == '"$INSTDIR\binaries\pdf-compressor-cli.exe" quick --target-size 5MB "%1"'
    !insertmacro PDFCOMPRESSOR_REMOVE_MENU "SystemFileAssociations\.pdf\shell\PDFCompressor"
  ${EndIf}
!macroend

!endif
