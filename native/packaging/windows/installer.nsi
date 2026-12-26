Unicode true
SetCompressor /SOLID lzma
SetCompressorDictSize 32
RequestExecutionLevel user
ManifestDPIAware true

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "1.21.3"
!endif
!ifndef PAYLOAD_FILE
  !error "PAYLOAD_FILE must name the built native executable"
!endif
!ifndef LICENSE_FILE
  !error "LICENSE_FILE must name the MITNC license text"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "Muran-Native_${APP_VERSION}_x64-setup.exe"
!endif

!define PRODUCT_NAME "幕间"
!define UNINSTALLER "$INSTDIR\uninstall.exe"
!define APPLICATION "$INSTDIR\muran.exe"
!define PREVIOUS "$INSTDIR\muran.exe.previous"
!define INCOMING "$INSTDIR\muran.update.exe"
!ifdef MURAN_TEST_MODE
  ; Compile-time-only smoke mode: never write the real product's uninstall
  ; registration or Start Menu entry when exercising the installer locally.
  !define UNINSTALL_KEY "Software\muran-native-installer-smoke\uninstall"
  !define SHORTCUT "$TEMP\muran-native-installer-smoke.lnk"
  !define DEFAULT_INSTALL_DIR "$TEMP\muran-native-installer-smoke-install"
!else
  !define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\幕间"
  !define SHORTCUT "$SMPROGRAMS\幕间.lnk"
  !define DEFAULT_INSTALL_DIR "$LOCALAPPDATA\幕间"
!endif

Name "${PRODUCT_NAME}"
OutFile "${OUT_FILE}"
InstallDir "${DEFAULT_INSTALL_DIR}"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
BrandingText "幕间 · 原生聆听室"
VIProductVersion "${APP_VERSION}.0"
VIAddVersionKey /LANG=2052 "ProductName" "幕间"
VIAddVersionKey /LANG=2052 "FileDescription" "幕间原生安装程序"
VIAddVersionKey /LANG=2052 "FileVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=2052 "ProductVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=2052 "InternalName" "Muran-Native-Setup"
VIAddVersionKey /LANG=2052 "OriginalFilename" "${OUT_FILE}"
VIAddVersionKey /LANG=2052 "LegalCopyright" "Copyright (c) muran"

Var WaitPid
Var WantRestart
Var UpdateMode
Var BackedUp
Var LicenseBackedUp

Function .onInit
  StrCpy $WaitPid ""
  StrCpy $WantRestart "0"
  StrCpy $UpdateMode "0"
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/WAITPID=" $R1
  ${IfNot} ${Errors}
    StrCpy $WaitPid $R1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/R" $R1
  ${IfNot} ${Errors}
    StrCpy $WantRestart "1"
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/UPDATE" $R1
  ${IfNot} ${Errors}
    StrCpy $UpdateMode "1"
  ${EndIf}
FunctionEnd

; The native updater supplies the old PID so it can finish saving, shut down
; playback and release both its executable and the single-instance mutex before
; files are replaced. An older Tauri updater does not know this switch; give its
; process::exit(0) a short grace period before trying the replacement.
Function WaitForPreviousProcess
  ${If} $WaitPid == ""
    ${If} $UpdateMode == "1"
      Sleep 1500
    ${EndIf}
    Return
  ${EndIf}
  ; SYNCHRONIZE (0x00100000) is sufficient and does not require PROCESS_ALL_ACCESS.
  System::Call 'kernel32::OpenProcess(i 1048576, i 0, i $WaitPid) p .r0'
  ${If} $0 == 0
    Return
  ${EndIf}
  System::Call 'kernel32::WaitForSingleObject(p $0, i 30000) i .r1'
  System::Call 'kernel32::CloseHandle(p $0)'
  ${If} $1 == 258
    MessageBox MB_ICONSTOP|MB_OK "上一版幕间没有在 30 秒内退出。没有替换任何文件，请关闭正在运行的幕间后再试。"
    Abort
  ${EndIf}
FunctionEnd

Function StopUpdate
  ${If} $BackedUp == "1"
    ClearErrors
    Rename "${PREVIOUS}" "${APPLICATION}"
  ${EndIf}
  Delete "${INCOMING}"
  Delete "$INSTDIR\LICENSE.txt.new"
  MessageBox MB_ICONSTOP|MB_OK "这次更新没有写入完成，原来的版本已保留。请回到幕间稍后重试。"
  Abort
FunctionEnd

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

Section "Install"
  Call WaitForPreviousProcess
  CreateDirectory "$INSTDIR"

  ; Extract beside the executable without touching the working version.
  ClearErrors
  File "/oname=${INCOMING}" "${PAYLOAD_FILE}"
  ${If} ${Errors}
    MessageBox MB_ICONSTOP|MB_OK "无法解压新版本，原来的版本没有改变。"
    Abort
  ${EndIf}

  ; Stage the license beside the executable. The old LICENSE.txt stays in
  ; place until the executable and uninstaller have been written successfully.
  Delete "$INSTDIR\LICENSE.txt.new"
  ClearErrors
  File "/oname=$INSTDIR\LICENSE.txt.new" "${LICENSE_FILE}"
  ${If} ${Errors}
    Delete "${INCOMING}"
    Delete "$INSTDIR\LICENSE.txt.new"
    MessageBox MB_ICONSTOP|MB_OK "无法准备许可文件，本轮安装没有完成；原来的程序与许可没有改变。"
    Abort
  ${EndIf}

  StrCpy $BackedUp "0"
  ${If} ${FileExists} "${APPLICATION}"
    Delete "${PREVIOUS}"
    ${If} ${FileExists} "${PREVIOUS}"
      Delete "${INCOMING}"
      Delete "$INSTDIR\LICENSE.txt.new"
      MessageBox MB_ICONSTOP|MB_OK "上一版备份文件正被占用，原来的版本没有改变。"
      Abort
    ${EndIf}
    ClearErrors
    Rename "${APPLICATION}" "${PREVIOUS}"
    ${If} ${Errors}
      Delete "${INCOMING}"
      Delete "$INSTDIR\LICENSE.txt.new"
      MessageBox MB_ICONSTOP|MB_OK "幕间正在使用旧版本，无法安全替换。原来的版本没有改变；请关闭幕间后再试。"
      Abort
    ${EndIf}
    StrCpy $BackedUp "1"
  ${EndIf}

  ClearErrors
  Rename "${INCOMING}" "${APPLICATION}"
  ${If} ${Errors}
    Call StopUpdate
  ${EndIf}

  ClearErrors
  WriteUninstaller "${UNINSTALLER}"
  ${If} ${Errors}
    Delete "${APPLICATION}"
    Call StopUpdate
  ${EndIf}

  ; Commit the notice only after the executable and uninstaller are in place.
  ; An existing notice is kept as LICENSE.txt.previous for the same manual
  ; rollback purpose as muran.exe.previous. No old notice is rewritten before
  ; this point, and a failed commit restores it before StopUpdate.
  StrCpy $LicenseBackedUp "0"
  ${If} ${FileExists} "$INSTDIR\LICENSE.txt"
    Delete "$INSTDIR\LICENSE.txt.previous"
    ${If} ${FileExists} "$INSTDIR\LICENSE.txt.previous"
      Delete "${APPLICATION}"
      Call StopUpdate
    ${EndIf}
    ClearErrors
    Rename "$INSTDIR\LICENSE.txt" "$INSTDIR\LICENSE.txt.previous"
    ${If} ${Errors}
      Delete "${APPLICATION}"
      Call StopUpdate
    ${EndIf}
    StrCpy $LicenseBackedUp "1"
  ${EndIf}
  ClearErrors
  Rename "$INSTDIR\LICENSE.txt.new" "$INSTDIR\LICENSE.txt"
  ${If} ${Errors}
    ${If} $LicenseBackedUp == "1"
      ClearErrors
      Rename "$INSTDIR\LICENSE.txt.previous" "$INSTDIR\LICENSE.txt"
    ${EndIf}
    Delete "${APPLICATION}"
    Call StopUpdate
  ${EndIf}

  CreateDirectory "$SMPROGRAMS"
  Delete "${SHORTCUT}"
  CreateShortCut "${SHORTCUT}" "${APPLICATION}"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "幕间"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "muran"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "MainBinaryName" "muran.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" '"${APPLICATION}"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"${UNINSTALLER}"'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1

  ClearErrors
  FileOpen $R0 "${APPLICATION}" r
  FileSeek $R0 0 END $R0
  FileClose $R0
  IntOp $R0 $R0 / 1024
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $R0

  ${If} $WantRestart == "1"
    Exec '"${APPLICATION}"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  Delete "${APPLICATION}"
  Delete "${PREVIOUS}"
  Delete "${INCOMING}"
  Delete "${UNINSTALLER}"
  ClearErrors
  Delete "$INSTDIR\LICENSE.txt"
  ${If} ${FileExists} "$INSTDIR\LICENSE.txt"
    MessageBox MB_ICONEXCLAMATION|MB_OK "未能删除许可文件 LICENSE.txt。请关闭占用它的程序，或手动将它移除。"
  ${EndIf}
  Delete "$INSTDIR\LICENSE.txt.new"
  Delete "$INSTDIR\LICENSE.txt.previous"
  Delete "${SHORTCUT}"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  RMDir "$INSTDIR"
SectionEnd
