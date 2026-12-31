; DeepChat NSH Windows NSIS Transition Installer
;
; Designed for 100% seamless silent upgrades from legacy Electron DeepChat (v1.2.x)
; via `electron-updater` (`/S --updated`), while preserving `%APPDATA%\DeepChat`.
;
; Matches electron-builder's deterministic UUIDv5 App GUID for `com.wefonk.deepchat`:
;   5220878b-7ef2-5ee3-b5b9-0403f8853ab4

Unicode True
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"

!ifndef PRODUCT_NAME
  !define PRODUCT_NAME "DeepChat"
!endif
!ifndef APP_ID
  !define APP_ID "com.wefonk.deepchat"
!endif
!ifndef APP_GUID
  !define APP_GUID "5220878b-7ef2-5ee3-b5b9-0403f8853ab4"
!endif
!ifndef APP_VERSION
  !define APP_VERSION "1.2.1-beta.1"
!endif
!ifndef TARGET_ARCH
  !define TARGET_ARCH "x64"
!endif
!ifndef SOURCE_DIR
  !error "SOURCE_DIR must be defined via /DSOURCE_DIR=..."
!endif
!ifndef OUT_FILE
  !error "OUT_FILE must be defined via /DOUT_FILE=..."
!endif

!define UNINSTALL_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_GUID}"

Name "${PRODUCT_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\${PRODUCT_NAME}"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${PRODUCT_NAME}.exe"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"

Var ShouldAutoRelaunch

Function .onInit
  StrCpy $ShouldAutoRelaunch "0"

  ; Check architecture compatibility (x64 vs arm64)
  ReadEnvStr $0 "PROCESSOR_ARCHITECTURE"
  ReadEnvStr $1 "PROCESSOR_ARCHITEW6432"
  ${If} "${TARGET_ARCH}" == "arm64"
    ${If} $0 != "ARM64"
    ${AndIf} $1 != "ARM64"
      ${IfNot} ${Silent}
        MessageBox MB_ICONEXCLAMATION "This installer is built for Windows ARM64."
      ${EndIf}
      Abort
    ${EndIf}
  ${EndIf}

  ; Reuse exact install directory from legacy Electron DeepChat (HKCU first, then HKLM)
  ReadRegStr $2 HKCU "${UNINSTALL_REG_KEY}" "InstallLocation"
  ${If} $2 != ""
    StrCpy $INSTDIR $2
  ${Else}
    ReadRegStr $2 HKLM "${UNINSTALL_REG_KEY}" "InstallLocation"
    ${If} $2 != ""
      StrCpy $INSTDIR $2
    ${EndIf}
  ${EndIf}

  ; Detect `--updated` or silent update invocation from legacy electron-updater
  ${GetParameters} $3
  ${GetOptions} $3 "--updated" $4
  ${IfNot} ${Errors}
    StrCpy $ShouldAutoRelaunch "1"
  ${EndIf}
  ${If} ${Silent}
    StrCpy $ShouldAutoRelaunch "1"
  ${EndIf}
FunctionEnd

Section "Install"
  ; Gracefully close any running DeepChat instance before swapping binaries
  nsExec::ExecToLog 'taskkill /IM "${PRODUCT_NAME}.exe" /T /F'
  Sleep 600

  SetOutPath "$INSTDIR"

  ; Clean up stale Electron 1.2.x runtime files inside $INSTDIR ONLY.
  ; User data under %APPDATA%\DeepChat is NEVER touched.
  RMDir /r "$INSTDIR\resources"
  RMDir /r "$INSTDIR\locales"
  RMDir /r "$INSTDIR\swiftshader"
  Delete "$INSTDIR\chrome_100_percent.pak"
  Delete "$INSTDIR\chrome_200_percent.pak"
  Delete "$INSTDIR\resources.pak"
  Delete "$INSTDIR\icudtl.dat"
  Delete "$INSTDIR\snapshot_blob.bin"
  Delete "$INSTDIR\v8_context_snapshot.bin"
  Delete "$INSTDIR\d3dcompiler_47.dll"
  Delete "$INSTDIR\ffmpeg.dll"
  Delete "$INSTDIR\libEGL.dll"
  Delete "$INSTDIR\libGLESv2.dll"
  Delete "$INSTDIR\vk_swiftshader.dll"
  Delete "$INSTDIR\vk_swiftshader_icd.json"
  Delete "$INSTDIR\vulkan-1.dll"
  Delete "$INSTDIR\LICENSE.electron.txt"
  Delete "$INSTDIR\LICENSES.chromium.html"

  ; Replace previous NSH core assets cleanly before extracting new build
  RMDir /r "$INSTDIR\core"
  File /r "${SOURCE_DIR}\*.*"

  ; Write uninstaller
  WriteUninstaller "$INSTDIR\Uninstall ${PRODUCT_NAME}.exe"

  ; Register deepchat:// URL protocol handler (HKCU)
  WriteRegStr HKCU "Software\Classes\deepchat" "" "URL:DeepChat Protocol"
  WriteRegStr HKCU "Software\Classes\deepchat" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\deepchat\DefaultIcon" "" '"$INSTDIR\${PRODUCT_NAME}.exe",0'
  WriteRegStr HKCU "Software\Classes\deepchat\shell\open\command" "" '"$INSTDIR\${PRODUCT_NAME}.exe" "%1"'

  ; Write exact Electron-compatible Uninstall registry entry (in-place upgrade, no duplicates)
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayName" "${PRODUCT_NAME}"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "Publisher" "ThinkInAIXYZ"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayIcon" "$INSTDIR\${PRODUCT_NAME}.exe,0"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "UninstallString" '"$INSTDIR\Uninstall ${PRODUCT_NAME}.exe"'
  WriteRegDWORD HKCU "${UNINSTALL_REG_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_REG_KEY}" "NoRepair" 1

  ; Shortcuts
  CreateShortCut "$DESKTOP\${PRODUCT_NAME}.lnk" "$INSTDIR\${PRODUCT_NAME}.exe"
  CreateShortCut "$SMPROGRAMS\${PRODUCT_NAME}.lnk" "$INSTDIR\${PRODUCT_NAME}.exe"
SectionEnd

Function .onInstSuccess
  ${If} $ShouldAutoRelaunch == "1"
    Exec '"$INSTDIR\${PRODUCT_NAME}.exe"'
  ${EndIf}
FunctionEnd

Section "Uninstall"
  nsExec::ExecToLog 'taskkill /IM "${PRODUCT_NAME}.exe" /T /F'
  Sleep 500
  Delete "$DESKTOP\${PRODUCT_NAME}.lnk"
  Delete "$SMPROGRAMS\${PRODUCT_NAME}.lnk"
  DeleteRegKey HKCU "${UNINSTALL_REG_KEY}"
  DeleteRegKey HKCU "Software\Classes\deepchat"
  RMDir /r "$INSTDIR"
SectionEnd
