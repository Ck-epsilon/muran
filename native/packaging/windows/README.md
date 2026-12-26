# Windows 原生安装器

**路径基准：** 下文中的 `native/...` 和 `scripts/native-release/...` 均为发布仓路径，
构建命令以 `native` 为当前目录。隔离开发仓 `native-1.21.0-dev` 没有 `native` 子目录及
发布脚本：对应安装器和本说明在 `packaging/windows/`，许可与通知在仓根。

`installer.nsi` 是原生版的 per-user NSIS 安装器，默认沿用旧 Tauri 版的安装位置
`%LOCALAPPDATA%\幕间\muran.exe`、卸载登记名「幕间」与应用身份，因此不会出现新旧两个
幕间并存。聆听文件夹、手账与 `%APPDATA%\studio.muran.listening-room` 下的数据不属于
安装目录，升级和卸载都不删除它们。

## 构建

需要一个已构建的原生 exe（正式安装包使用启用 `native-updater` feature 的 release 构建）：

```powershell
$makensis = "$env:LOCALAPPDATA\tauri\NSIS-3.13\makensis.exe"
& $makensis /V2 /INPUTCHARSET UTF8 /DAPP_VERSION=1.21.4 `
  "/DPAYLOAD_FILE=E:\path\to\muran-native.exe" `
  "/DLICENSE_FILE=E:\path\to\muran\native\LICENSE" `
  "/DNOTICES_FILE=E:\path\to\muran\native\THIRD_PARTY_NOTICES.txt" `
  "/DOUT_FILE=E:\path\to\Muran-Native_1.21.4_x64-setup.exe" `
  packaging\windows\installer.nsi
```

`.github/workflows/native-release.yml` 在 `native-v<版本>` 标签上执行锁定测试、release
构建、NSIS 打包、用受保护的旧 minisign 私钥给安装器签名、生成独立
`latest-native.json`，并仅在资产检查通过后发布。它把原 v1.4.0 的 `latest.json` 原样
附带到新 release，避免 GitHub 仓库级 latest 地址令旧 Tauri 客户端拿到混合更新源。

`LICENSE_FILE` 必须指向仓库中的 `native/LICENSE`（MITNC-1.0），源码根目录的 `LICENSE`
与该文件逐字节相同。`NOTICES_FILE` 必须指向 `native/THIRD_PARTY_NOTICES.txt`。这份
通知由 `scripts/native-release/New-NativeThirdPartyNotices.ps1` 从锁定的 Windows
目标 Cargo 解析图与各 crate 归档中的实际许可文件生成；范围、来源哈希和每个条目的
许可原文都在通知文件内。它包含解析图中 285 个第三方包（含构建时包及解析到、但当前
特性未启用的条目），不等于断言这 285 个包都链接进最终可执行文件。发布预检固定这份
通知的 SHA-256，并在构建前用 `-Check` 重新从 `cargo metadata` 与随仓库保存的
上游补充许可核对。

安装器先把许可和通知分别解压为同一目录的 `LICENSE.txt.new` 与
`THIRD_PARTY_NOTICES.txt.new`，此时不碰正在使用的两个活动文件；任一暂存失败会尝试清理
已解压文件与 `muran.update.exe`，但共享占用或删除失败时可能留下文件。只有新
`muran.exe` 与卸载器都写出成功后，才依次
把已有的活动 `LICENSE.txt`、`THIRD_PARTY_NOTICES.txt` 改名为各自的 `.previous`，
再把两个 `.new` 改名到位。提交任一步失败会删除新的 `muran.exe` 并进入
`StopUpdate`：它除尝试恢复上一版 exe、尝试清除 incoming 与两个 `.new` 外，还会对已提交
或已备份的许可／通知尝试删除新文件并把 `.previous` 改名回来。恢复改名仍不检查错误，
因此不能把这段描述当作整个安装过程或两个文件之间的事务保证。成功安装后保留上一份
许可与通知；用户手动回退 exe 时不会自动回退旁置的许可或通知。卸载时尝试删除活动
`LICENSE.txt`、`THIRD_PARTY_NOTICES.txt` 与两者的 `.new`／`.previous`；任一活动文件
仍存在时会分别提示占用或权限问题，辅助副本删除后仍没有再检查。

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

### 1.21.4 正式签名包（2026-12-26）

[`native-v1.21.4`](https://github.com/Ck-epsilon/muran/releases/tag/native-v1.21.4) 是
该原生更新通道的正式发布，标签提交
`647fe84736910aaaae55f18c2cf583bd8b761675`。run
[51904064919](https://github.com/Ck-epsilon/muran/actions/runs/51904064919) 成功，
2026-12-26T05:52:57Z 发布为正式、非预发布 Release，恰有五个公开资产。官方安装器
10,481,946 字节，SHA-256
`5f5bec1204950eab78c01b0274f02f2defe19df0f22035b9d012f1688abcc6f0`；独立验签器与
bundle 校验均退出 0。资产哈希、验签输出和匿名滚动地址回读见
[`RELEASE.md`](../../../RELEASE.md)。

正式签名包的真实验收 `run-03` 以 `outcome=passed`、退出 0 完成：

- 在本机真实已安装的官方 1.21.2 上由应用自动准备 1.21.4。点击前暂存副本与公开安装器
  逐字节相同；点击「重启更新」后旧进程退出 0，新进程自动重启。
- 新活动 exe 为 16,936,960 字节，SHA-256
  `b358da99799457503d02e699563367bbd55a63effd6ad0c47db731d8c7727e3f`，与同一公开
  安装器全新 control 安装的 exe 相同。两处 `LICENSE.txt` 均为 5,170 字节、
  `b85ff5ed9853c418c778f9e838d7a454b1b58ead82761670ac037af08d90be6c`；两处
  `THIRD_PARTY_NOTICES.txt` 均为 3,048,673 字节、
  `a5147dd7888414fb4a9d7abba42f1e46cbd318789416b387ac6337b59d6401ac`；两处
  `uninstall.exe` 均为 54,183 字节、
  `269b01b6fa39b34f5732ffb102a9ca7c909053300d8ed5e43d57479d2143c42c`。
- 用新包自带的 `uninstall.exe /S` 静默卸载 control 安装，退出 0；隔离安装目录、开始
  菜单快捷方式和 HKCU 登记消失，隔离房间数据指纹不变。最后恢复验收前的真实 1.21.2
  快照并独立回读，记录的全部基线字段一致、muran 进程数为 0。
- 边界：这是已安装 1.21.2 的原机可逆验收，不是 clean-VM，不是从真实旧 Tauri 自动
  迁移，也没有切换原机默认入口（仍为 1.21.2）。安装器没有 Authenticode 签名；磁盘满、
  ACL 拒绝、掉电或进程被杀、恢复改名再次失败等失败域没有因这次验收而变为已覆盖。

### R27：1.21.3 含第三方通知的 test-mode 候选（2026-12-26）

这里记录的是未签名、启用 `/DMURAN_TEST_MODE` 和 `/DAPP_VERSION=1.21.3` 的本地调试
安装器，不是正式发行包。NSIS 3.13 以前述 `NOTICES_FILE` 指向的 **3,048,673 字节**通知
（SHA-256 `03c0adbb94e5424e38e92ee498f787f54b32a962a1081d1e68cf25e55819de28`）、
MITNC `LICENSE.txt` 和开发调试 payload 编译出 16,602,775 字节的未签名
`third-party-test-mode-setup.exe`（SHA-256
`b90545daa271b290b79b752059ffd688537e6caeb318be12a771ccf241ed6fd6`）。证据、
命令和完整哈希见
`E:\muran-relief-work\native-repair-evidence\r26\native-third-party-r27\report.md`。

- 缺 `/DNOTICES_FILE` 的编译以退出码 1 终止：`!error: NOTICES_FILE must name the native
  third-party notices`，未生成安装器。
- 隔离静默首装后目录恰有 `muran.exe`、`uninstall.exe`、`LICENSE.txt` 和
  `THIRD_PARTY_NOTICES.txt`；四个文件的 SHA-256 与编译输入逐一相同。静默卸载删除隔离
  安装目录、测试快捷方式和测试登记；只读复核真实安装的 1.21.2 显示版本和 exe 哈希不变。
- 重装前把隔离安装目录中的活动 exe、许可和通知替成可辨认的旧版标记字节。成功后活动
  三文件是应有的新字节，三个 `.previous` 分别保留这三个旧标记；目录只有预期的 7 个
  文件，无 `.new` 或 `muran.update.exe`。随后静默卸载清空隔离目录。
- 用只读共享锁注入五组更新失败（安装器显示消息框，关闭后退出码 2）：活动
  `LICENSE.txt` 的备份改名失败；旧 `uninstall.exe` 使 `WriteUninstaller` 失败；旧
  `THIRD_PARTY_NOTICES.txt` 的备份改名失败（此时旧许可已备份）；预建并锁住
  `THIRD_PARTY_NOTICES.txt.new` 使通知暂存失败；在通知暂存完成后锁住这个实际生成的通知
  文件，使通知提交失败（此时新许可已提交）。每组退出后都已恢复旧 exe、旧许可和旧通知
  标记。前三种阻断在退出后没有 `.new`、`.previous` 或 incoming 残留。后两种由测试自己和
  外部锁住的 `.new` 在安装器退出后仍存在，锁释放后测试记录其哈希并手工移除，再执行卸载。
  通知暂存失败显示专用的“无法准备第三方通知文件”提示。
- 对修订后的预检做了正例与 25 个定向负例；负例逐项拒绝（含通知字节改写、遗漏通知
  文件／路径定义／暂存／提交顺序／清理、workflow 缺传参或缺 `-Check`、打包说明缺
  `/DNOTICES_FILE`）。独立解析器核对通知的 285 个唯一编号条目、536 个成对的文本开始／
  结束标记（501 个 crate 文件、35 个上游补充）与 CSV 逐包一致。

R27 只覆盖这些本地可控分支。后续 1.21.4 的 run-03 已补上正式签名包、真实已安装旧
原生版升级与卸载成功路径；仍未对真实旧 Tauri 自动迁移、磁盘满／ACL 拒绝写入／提交
中途掉电或进程被杀、恢复改名再次失败、提交后快捷方式或登记写入失败、卸载占用等边界
作验证；恢复改名仍不检查错误。不能把任一段记录当作整个安装过程或许可与通知之间的
事务保证。

### 前一轮（R25）

R25 曾用未包含第三方通知的较早 test-mode 安装器验证仅许可的静默安装、重装、卸载和
两个只读占用失败例，封存记录在
`E:\muran-relief-work\native-repair-evidence\r26\license-adoption-r25\`。它不说明当前
含通知的安装器，也不能代替本轮或正式发布验证。首轮复核前
`r26\installer-compile-smoke.log` 与 `r26\installer-smoke-test.exe` 的旧测试记录已被
本轮候选与证据替代，不得用于说明当前安装器的验证范围。
