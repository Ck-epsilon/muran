# Windows 原生安装器

`installer.nsi` 是原生版的 per-user NSIS 安装器，默认沿用旧 Tauri 版的安装位置
`%LOCALAPPDATA%\幕间\muran.exe`、卸载登记名「幕间」与应用身份，因此不会出现新旧两个
幕间并存。聆听文件夹、手账与 `%APPDATA%\studio.muran.listening-room` 下的数据不属于
安装目录，升级和卸载都不删除它们。

## 构建

需要一个已构建的原生 exe（正式安装包使用启用 `native-updater` feature 的 release 构建）：

```powershell
$makensis = "$env:LOCALAPPDATA\tauri\NSIS-3.13\makensis.exe"
& $makensis /V2 /INPUTCHARSET UTF8 /DAPP_VERSION=1.21.3 `
  "/DPAYLOAD_FILE=E:\path\to\muran-native.exe" `
  "/DLICENSE_FILE=E:\path\to\muran\native\LICENSE" `
  "/DOUT_FILE=E:\path\to\Muran-Native_1.21.3_x64-setup.exe" `
  packaging\windows\installer.nsi
```

`.github/workflows/native-release.yml` 在 `native-v<版本>` 标签上执行锁定测试、release
构建、NSIS 打包、用受保护的旧 minisign 私钥给安装器签名、生成独立
`latest-native.json`，并仅在资产检查通过后发布。它把原 v1.4.0 的 `latest.json` 原样
附带到新 release，避免 GitHub 仓库级 latest 地址令旧 Tauri 客户端拿到混合更新源。

`LICENSE_FILE` 必须指向仓库中的 `native/LICENSE`（MITNC-1.0），源码根目录的 `LICENSE`
与该文件逐字节相同。安装器先把许可解压为旁置的 `LICENSE.txt.new`，此时不碰正在使用的
`LICENSE.txt`；只有新 `muran.exe` 与卸载器都写出成功后，才把旧许可改名为
`LICENSE.txt.previous`，再把新许可改名到位。提交前的失败分支移除 `.new` 和未完成的新
程序，不改变旧许可；提交改名失败则尝试恢复旧许可并回到 `StopUpdate`。安装成功后保留
上一份许可（与 `muran.exe.previous` 对应用作手动回滚），卸载时尝试删除
`LICENSE.txt`、`.new` 与 `.previous`；若活动许可仍存在，卸载器会提示占用或权限问题。

## 更新协议

- 应用只在用户点「重启更新」后启动本轮验签通过的安装器；
- 原生参数为 `/S /UPDATE /R /WAITPID=<旧 PID>`；
- 安装器等待旧进程退出（最长 30 秒），先在同一目录写入 `muran.update.exe`；
- 旧 `muran.exe` 改名为 `muran.exe.previous`，再把新文件改名到位；
- 任何改名失败都恢复原 `muran.exe` 并移除未完成文件；成功安装后才保留上一版；
- 更新失败不会覆盖用户数据。手动回滚时关闭幕间，把 `muran.exe.previous` 改名回
  `muran.exe`；旧 Tauri 版在第一轮升级后也保存在这个回滚文件里。
- 为兼容可能的旧 Tauri 更新器调用，接受 `/UPDATE /R` 并在没有 WAITPID 时给旧进程
  1.5 秒退出时间；未把此兼容路径当作已验证的旧 Tauri 自动迁移方案。

## 已验证范围

`r26\installer-compile-smoke.log` 与 `r26\installer-smoke-test.exe` 记录测试模式编译成功。
用 `/DMURAN_TEST_MODE` 将注册表和快捷方式改写到隔离位置后，真实运行验证了：静默全新
安装、同目录再次更新（生成 `.previous`、无残留 `.update.exe`）、静默卸载（移除产品
文件与测试注册项，保留非产品文件），并复核真实 HKCU「幕间」登记仍是原来的 1.3.0。

尚未验证：在隔离 Windows VM 中从真实旧 Tauri 自动迁移、原生旧版→新版重启后的完整
升级、失败中断后的手动/自动回滚、长时间占锁和 SmartScreen 提示。测试模式的隔离路径
不能替代这些验收。
