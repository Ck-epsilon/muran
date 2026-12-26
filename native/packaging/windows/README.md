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

本轮许可复核编译的是启用 `/DMURAN_TEST_MODE` 的未签名 test-mode 安装器，附带开发调试
payload，不是正式发行包。2026-12-26 的隔离运行验证了：

- 静默首装：安装目录只有 `muran.exe`、`uninstall.exe` 和 adopted MITNC 的
  `LICENSE.txt`。测试模式使用隔离登记和快捷方式；只读复核本机已安装的真实 1.21.2，
  其显示版本与 exe 哈希没有被这次测试改动。
- 同目录同版本重装：活动程序与 `muran.exe.previous`、活动许可与
  `LICENSE.txt.previous` 分别同哈希，许可均为 adopted 字节，无残留 `LICENSE.txt.new`
  或 `muran.update.exe`。此测试的旧、新 exe 本来就是同一字节。
- 静默卸载：隔离目录、测试快捷方式与测试登记清除，真实 1.21.2 的显示版本和 exe 哈希
  仍不变。
- 只读共享占用活动 `LICENSE.txt` 后静默重装：安装器已经写出新 exe 和卸载器，随后在
  许可改名处失败并显示未写入完成。旧 exe、被替成可辨认标记的旧许可字节均原样保留，
  `.new`、`.previous`、incoming 已清除。本例没有进入“旧许可已改名成功、随后新许可
  改名失败”的恢复分支；新增卸载器没有备份或恢复，而且旧、新卸载器在此同版本测试中
  本来就同字节，不能从最终哈希断言它被重置。
- 只读共享占用旧 `uninstall.exe` 后静默重装：`WriteUninstaller` 失败并显示同一恢复
  提示，旧 exe 与旧许可字节原样保留，临时副本清除。

本轮未注入：向 `.new` 写入新许可本身失败；旧许可改名成功后新许可改名失败及其恢复
再次失败；卸载时活动 `LICENSE.txt` 被占用，或 `.new`／`.previous` 删除失败。卸载器
只在活动许可仍存在时提示，辅助副本删除后未再检查；许可提交成功后的快捷方式、登记
写入失败也不回滚。这些是受限许可提交的边界，不是整个安装过程的事务保证。

尚未验证：在隔离 Windows VM 中从真实旧 Tauri 自动迁移、原生旧版到新版的跨版本升级、
旧新字节不同的失败升级、真实签名包与更新链、长期占锁和 SmartScreen。测试模式的隔离
路径不能替代正式发布验收。首轮复核前 `r26\installer-compile-smoke.log` 与
`r26\installer-smoke-test.exe` 的旧测试记录已被本轮候选与证据替代，不得用于说明当前
安装器的验证范围。
