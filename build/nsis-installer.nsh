!include LogicLib.nsh
!include x64.nsh

!ifndef BUILD_UNINSTALLER
  Function checkVCRedist
    ${If} $1 == "arm64"
      ReadRegDWORD $0 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\arm64" "Installed"
    ${Else}
      ReadRegDWORD $0 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64" "Installed"
    ${EndIf}
  FunctionEnd

  Function checkArchitectureCompatibility
    StrCpy $0 "0"
    StrCpy $1 ""
    StrCpy $3 ""

    ${If} ${RunningX64}
      ReadEnvStr $2 "PROCESSOR_ARCHITECTURE"
      ReadEnvStr $4 "PROCESSOR_ARCHITEW6432"
      ${If} $2 == "ARM64"
      ${OrIf} $4 == "ARM64"
        StrCpy $1 "arm64"
      ${Else}
        StrCpy $1 "x64"
      ${EndIf}
    ${Else}
      StrCpy $1 "x86"
    ${EndIf}

    !ifdef APP_ARM64_NAME
      !ifdef APP_64_NAME
        StrCpy $3 "universal"
      !else
        StrCpy $3 "arm64"
      !endif
    !else
      !ifdef APP_64_NAME
        StrCpy $3 "x64"
      !endif
    !endif

    ${If} $3 == ""
      StrCpy $3 "x64"
    ${EndIf}

    ${If} $3 == "universal"
      StrCpy $0 "1"
    ${ElseIf} $1 == $3
      StrCpy $0 "1"
    ${Else}
      StrCpy $0 "0"
    ${EndIf}
  FunctionEnd
!endif

!macro customInit
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  Push $6

  Call checkArchitectureCompatibility
  ${If} $0 != "1"
    MessageBox MB_ICONEXCLAMATION "\
      Architecture Mismatch$\r$\n$\r$\n\
      This installer is not compatible with your system architecture.$\r$\n\
      Your system: $1$\r$\n\
      App architecture: $3$\r$\n$\r$\n\
      Please download the correct version from:$\r$\n\
      https://deepchat.thinkinai.xyz/"
    ExecShell "open" "https://deepchat.thinkinai.xyz/"
    Abort
  ${EndIf}

  ${If} $3 == "universal"
    StrCpy $2 $1
  ${Else}
    StrCpy $2 $3
  ${EndIf}

  ${If} $2 == "x86"
    Goto ContinueInstall
  ${EndIf}

  Push $2
  Call checkVCRedist
  Pop $2
  ${If} $0 == "1"
    Goto ContinueInstall
  ${EndIf}

  MessageBox MB_YESNO "\
    NOTE: ${PRODUCT_NAME} requires $\r$\n\
    'Microsoft Visual C++ Redistributable' ($2)$\r$\n\
    to function properly.$\r$\n$\r$\n\
    Download and install now?" /SD IDYES IDYES InstallVCRedist IDNO DontInstall

  InstallVCRedist:
    StrCpy $5 "https://aka.ms/vs/17/release/vc_redist.$2.exe"
    StrCpy $6 "$TEMP\vc_redist.$2.exe"
    inetc::get /CAPTION " " /BANNER "Downloading Microsoft Visual C++ Redistributable ($2)..." "$5" "$6"
    ExecWait "$6 /install /norestart"

    Push $2
    Call checkVCRedist
    Pop $2
    ${If} $0 == "1"
      Goto ContinueInstall
    ${EndIf}

    MessageBox MB_ICONSTOP "\
      There was an unexpected error installing$\r$\n\
      Microsoft Visual C++ Redistributable.$\r$\n\
      The installation of ${PRODUCT_NAME} cannot continue."
    Abort

  DontInstall:
    Abort

  ContinueInstall:
    Pop $6
    Pop $5
    Pop $4
    Pop $3
    Pop $2
    Pop $1
    Pop $0
!macroend
