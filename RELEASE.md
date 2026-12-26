# 发布记录：幕间原生版

## 1.21.5（已发布：RC1 推送网络失败，RC2 成功；2/2）

### 交付版本

- 版本号：**1.21.5**；标签 `native-v1.21.5` → 提交
  `00ae1487f9da5ac475e26db83571e42bd70d3a06`。公开 Release id `498441793`，
  `publishedAt=2026-12-26T13:26:11Z`，`draft=false`、`prerelease=false`、仓库 latest。
- 交付范围：Windows x64 原生版的 per-user 安装器、安装器签名及校验和、
  `latest-native.json` 原生更新源、为旧客户端保留的 `latest.json` 副本，共五个资产；
  安装器随附 MITNC-1.0 `LICENSE.txt` 与完整原生第三方通知。既有 `native-v1.21.4`
  及更早的 Release、标签、资产不重写、不移动。
- 交付给谁：GitHub `Ck-epsilon/muran` 的 Windows x64 原生版用户，包括已安装
  1.21.4 的用户。这是新补丁版本；用于交付 1.21.4 之后的四个修复，不复用旧标签。
- 1.21.5 带入的修复：聆听室画片固定为 16:10 画框（非 16:10 源图居中裁切，
  不拉伸；源文件不改）；写权限恢复后清除旧的“无法写入设置”保存失败告警
  （成功保存时移除该次失败文本，不误清载入恢复/只读阻碍告警；保存失败之后追加的
  清理告警也保留。若此前已有载入/清理告警、随后发生保存失败，仍沿用原来的覆盖行为）；
  大尺寸静态 PNG 画片不再被动画探针误拒；动画头扫描加固。对应已复核源码来自开发集成分支的
  `8cec193`、`e3c9427`、`85f06c6`、`bc116f7`（本候选对发布仓的对应提交是下一项）。
  相对 `d9fd6b6` 还带入已审核的 test-only 变化（HTTP-date Retry-After 测试、后台收件
  箱测试、`ActivationWatch::inert_for_test` 测试辅助）；无生产行为变化。

### 构建前检查与冻结输入

- 源码提交：`2553e25acabac2814a183bfab4ee042578d382b7`（对发布仓 `native/` 同步
  上述开发改动、升位 1.21.5、更新通知与候选文档）。其后的提交只增加本发布记录
  与候选文档补正；标签指向包含这些记录的提交，不再改可执行文件、安装器、许可或通知输入。
- `native/Cargo.lock` SHA-256 `83dab6afd2a810e84c1ef92462acd5771976850897d302f59ab9f166aeeb118c`；
  `native/THIRD_PARTY_NOTICES.txt` 3,048,673 字节，SHA-256
  `d99f3aa84ee2192131289f3c7ec3824b5363e40038a53a5eb362f5bc0bee564a`（285 个编号条目）。
- 工具链：rustc 1.100.1 (20ddd0171 2026-11-25)、cargo 1.100.1 (3acc79c0c 2026-11-05)；
  GitHub Actions 使用 windows-latest 与 `dtolnay/rust-toolchain@stable`。
- 已通过开发用检查：`cargo fmt --all -- --check` 退出 0；在 `native/` 跑
  `cargo test --locked -- --test-threads=1` 与
  `cargo test --locked --features native-updater -- --test-threads=1`，均
  **474 passed / 0 failed / 1 ignored**；`Get-NativeReleaseMetadata.ps1 -Tag
  native-v1.21.5` 通过（版本 1.21.5，安装器名 `Muran-Native_1.21.5_x64-setup.exe`）；
  `New-NativeThirdPartyNotices.ps1 -Check` 通过（285 entries，3,048,673 B）。
- 正式构建命令（发出即计本轮）：`git push origin refs/tags/native-v1.21.5`，从本记录
  所在提交打轻量/普通标签并推送，触发一次 `.github/workflows/native-release.yml`
  完成锁定测试、release 构建、NSIS 打包、受保护密钥签名、草稿资产复验与发布。
- 验收/冒烟：`scripts/native-release/Test-NativeReleaseBundle.ps1 -Version 1.21.5
  -Repository Ck-epsilon/muran -BundleDirectory <下载目录>` 及独立验签器；从公开
  资产下载后用安装器更新当前实际入口，再实际启动确认画片为 16:10、旧失败告警清除。
  结果在发布后追记于此；正式发布资产哈希以工作流和验收记录为准。
- 回滚点：上一版 Release `native-v1.21.4`，标签提交
  `647fe84736910aaaae55f18c2cf583bd8b761675`；安装器原始 SHA-256
  `5f5bec1204950eab78c01b0274f02f2defe19df0f22035b9d012f1688abcc6f0`。

### 正式发布结果与当前实际入口

- 成功工作流 run
  [51952731018](https://github.com/Ck-epsilon/muran/actions/runs/51952731018)：
  `headSha=00ae1487f9da5ac475e26db83571e42bd70d3a06`，`createdAt=2026-12-26T13:13:14Z`，
  `updatedAt=2026-12-26T13:26:58Z`，`status=completed`、`conclusion=success`；
  build/sign/draft-download-recheck/publish/latest 全步骤成功。公开 Release：
  <https://github.com/Ck-epsilon/muran/releases/tag/native-v1.21.5>（五个资产）：

  | 资产 | 字节数 | SHA-256 |
  |---|---:|---|
  | `Muran-Native_1.21.5_x64-setup.exe` | 10,483,746 | `6dbaee1614e4c9bc0ff71755c3ddd07ef60f22abb346d16fd6e012d951f769eb` |
  | `Muran-Native_1.21.5_x64-setup.exe.sha256` | 100 | `bcb9ab6a2e5a02b9ae0e358368369a881d2dc90c248231617457b48c02906301` |
  | `Muran-Native_1.21.5_x64-setup.exe.sig` | 444 | `842c2672938814ee95fe83a0326c0f25722095b437b27bd4f898e7bb1d21186d` |
  | `latest-native.json` | 844 | `910a1229420d89c5b99da38be6c38a5ae5623e2aa47c8133d0e6ee715c29ff47` |
  | `latest.json` | 8,106 | `e5a3e4dfc1643865d6072ad47646f662e4151c083959c8a247f6a779944df787` |

  实际下载的上述五个资产通过了 `Test-NativeReleaseBundle.ps1 -Version 1.21.5 ...
  -BundleDirectory <下载目录>` 的逐项 `VALID` 和独立公钥验签器
  `VERIFIED installer=… bytes=10483746 version=1.21.5 key_id=627893B4C1AF4C8E`。
  `latest-native.json` 的 version/平台/下载 URL/signature 指向该 Release；
  `latest.json` 仍为旧客户端保留的同一份 8,106 B 文件。

- 当前真实入口已用同一个公开安装器更新：2026-12-26T13:28:22.6049371Z 至
  13:28:25.3564335Z，PID 27004，参数 `/S`，退出码 0，2,746.568 ms，无重定向。
  HKCU 卸载登记 `DisplayVersion=1.21.5`；活动
  `C:\Users\cxk\AppData\Local\幕间\muran.exe` 16,939,520 B，
  SHA-256 `d2056f8526dbd096a21930b670754ea9cadde40576bb06efcc623b7f7acb6985`。
  `muran.exe.previous` 是安装前的 1.21.4 活动 exe（16,936,960 B，
  `b358da99799457503d02e699563367bbd55a63effd6ad0c47db731d8c7727e3f`）。
  安装目录同时保留新的 `LICENSE.txt`（5,170 B，`b85ff5ed…90be6c`）、
  `THIRD_PARTY_NOTICES.txt`（3,048,673 B，`d99f3aa8…bee564a`）及对应
  `.previous` 和 `uninstall.exe`（54,183 B，`fa047c54…8015444`）。
  安装前后真实 Roaming 两文件与 Local WebView 缓存逐文件相同、Muran 进程 0。
- 真实开始菜单快捷方式 `…\Programs\幕间.lnk`（无参数）首启了新的活动 exe：
  PID 32020，路径确认 `C:\Users\cxk\AppData\Local\幕间\muran.exe`，响应中，
  exit 0，12,070.401 ms，无超时/强杀、无残留。内建捕获
  `proof/first-run-room.png` 1770×1140，2,805,373 B，SHA-256
  `128bfea9d8e1bcf142d273e4c75f42d238911026b113fd813bbc84b45db86d26`；
  实际打开确认聆听室画片卡呈 16:10（不再是 1.21.4 的方形），顶部也没有旧的
  “无法写入设置”告警。这是程序化内建截图/自动退出，不是人工键鼠、可听输出或整份
  25 条缺陷在正式 1.21.5 上逐条重走。证据见
  `native-repair-evidence/r26/release-1-21-5-r53/`。
- 发布与安装后总目标中其他未验收项（物理输入、真实设备/听感、在线失败门禁等）
  不因本次补丁发布而自动完成；不改写 1.21.4 或更早封存记录。

### RC 计数

已用轮次：2 / 2（RC1 HTTPS 推送失败未到远端，未触发工作流；RC2 成功并发布）

| 轮次 | 时间 | 构建命令 | 源码哈希 | 结果 | 产物与哈希 | 阻断缺陷 |
|---|---|---|---|---|---|---|
| RC1 | 2026-12-26 21:12 +08:00 发出（原预登记 21:04:53，c27efa0） | `git push origin refs/tags/native-v1.21.5` | `3811d1c6c18579ac5c84cf320ffb9e04cd52f064`（源码仍为 `2553e25…`） | **失败**：客户端 `Recv failure: Connection was reset`；`git ls-remote` 无远端标签，GitHub API 返回 404，无新 run；未进入云端构建 | 未生成产物；RC 计数已用 1 轮 | 网络传输失败，非代码/元数据缺陷；未开始构建 |
| RC2 | 2026-12-26 21:13 +08:00 发出（预登记在当次提交） | `git push origin refs/tags/native-v1.21.5`（经本机代理） | 标签 `00ae1487f9da5ac475e26db83571e42bd70d3a06`；源码 `2553e25…` | **成功**：run 51952731018，13:13:14Z–13:26:58Z；13:26:11Z 发布 | 五个资产，安装器 10,483,746 B，SHA-256 `6dbaee16…1f769eb`；见上 | 无 |

**当前状态：** 已完成本次 1.21.5 补丁发布与真实入口更新。RC 计数 2/2 已用尽；
未发出第三轮，未移动旧标签。后续只可做只读复核、文档记录或在另一个新版本号下重新评估。

---

# 1.21.4 发布记录（历史归档，原文保留）

> 时点说明：本文的正式发布与验收记录写于 R28 时点，当时真实默认入口仍为 1.21.2。
> 2026-12-26 的后续 R29 已完成真实默认入口切换、首启与文件回读，见文末“后续状态”。
> R28 的封存报告、证据和公开资产没有被改写。

## 交付版本

- 版本号：1.21.4；标签 `native-v1.21.4`；标签提交
  `647fe84736910aaaae55f18c2cf583bd8b761675`。
- 2026-12-26 正式发布：[幕间原生版 1.21.4](https://github.com/Ck-epsilon/muran/releases/tag/native-v1.21.4)
  （Release id `498092875`，`draft=false`、`prerelease=false`，发布 API 时间
  `2026-12-26T05:52:57Z`）。仓库 `releases/latest` 也指向该标签，恰有五个资产。
- 交付范围：Windows x64 原生版的 per-user 安装器、安装器签名及校验和、`latest-native.json`
  原生更新源，以及为旧客户端保留的 `latest.json` 副本；安装器随附 adopted MITNC-1.0
  `LICENSE.txt` 与完整原生第三方通知。既有 `native-v1.21.3` 及更早的发布、标签和历史包
  不重写、不补发。
- 交付给谁：GitHub `Ck-epsilon/muran` 的 Windows x64 原生版用户，包括从已安装原生版走
  签名自动更新通道的用户。该版本使用新的版本号，没有复用旧的 `native-v1.21.3` 标签。

## 正式发布结果

- [Native Release run 51904064919](https://github.com/Ck-epsilon/muran/actions/runs/51904064919)：
  `push`、`headSha=647fe84736910aaaae55f18c2cf583bd8b761675`，status
  `completed`，conclusion **success**；`2026-12-26T05:38:26Z` 开始，
  `2026-12-26T05:53:53Z` 更新。唯一 job `160473991314` 也以 success 完成。
- 该 run 完成了锁定测试、原生构建、NSIS 打包、签名、草稿上传回读、发布回读及全部 post
  steps。正式发布轮次到此用尽：RC1 失败，RC2 成功；**未发出第三轮构建、未再移动标签**。
- 公开 Release 资产（`gh release download` 取得并逐项核对 API 的字节数、digest、
  `.sha256`、`.sig` 和更新清单）：

| 资产 | 字节数 | SHA-256 |
| --- | ---: | --- |
| `Muran-Native_1.21.4_x64-setup.exe` | 10,481,946 | `5f5bec1204950eab78c01b0274f02f2defe19df0f22035b9d012f1688abcc6f0` |
| `Muran-Native_1.21.4_x64-setup.exe.sha256` | 100 | `67a89e2935927c4a4235cbad5b8da462733f40e94b0df1ca9ff8d2752ee55684` |
| `Muran-Native_1.21.4_x64-setup.exe.sig` | 444 | `8cfc6b481b474bd5094d9f1e60ab9ad4b86ecd341afe03999bc1d6e5ac00620c` |
| `latest-native.json` | 844 | `946a659730dc464c06c679df1f2fe288c42966047abb8a46a6fcb44d13adc167` |
| `latest.json` | 8,106 | `e5a3e4dfc1643865d6072ad47646f662e4151c083959c8a247f6a779944df787` |

### 发布后校验

- `.sha256` 的文本与安装器实际 SHA-256 一致。`latest-native.json` 的 version 为 1.21.4，
  platform 为 `windows-x86_64-nsis`，url 指向本 Release 的安装器资产，signature 与 `.sig`
  去掉首尾空白后逐字相同；legacy `latest.json` 的字节未变。
- 独立 verifier 用仓库固定公钥、`.sig` 和安装器核对，退出 0：`VERIFIED`，安装器
  10,481,946 字节，version 1.21.4，`key_id=627893B4C1AF4C8E`。
- `Test-NativeReleaseBundle.ps1 -Version 1.21.4 -Repository Ck-epsilon/muran -BundleDirectory
  <下载目录>` 在独立 PowerShell 子进程中退出 0，逐项 `VALID` 安装器哈希、manifest 签名与
  legacy manifest 哈希。第一次直接点调用 `.ps1` 后外层脚本误把空 `$LASTEXITCODE` 当失败，
  原始日志保留；以子进程退出码及输出为准。
- 匿名跟随两个公开滚动地址
  `releases/latest/download/latest-native.json` 与 `releases/latest/download/latest.json`
  均得到 HTTP 200，最终资产属于 `native-v1.21.4`，字节数与 SHA-256 分别与上表一致。
- 安装器由原生更新器的 minisign 兼容签名保护；Windows Authenticode 状态仍是
  `NotSigned`。它不是 Authenticode 代码签名证书签发的安装包。

### 正式签名包的真实安装、升级与卸载验收

最终产物是 `native-repair-evidence/r26/licensed-1-21-4-r28/real-upgrade-r28/run-03/`，
`final-summary.json` 为 `outcome=passed`，调用退出 0：

- 用官方 1.21.2 安装器（`731bd001145183472621ab6d61d11a732b4e29729f0174d42498e5c2c3831c79`）
  建立真实已安装的 1.21.2，活动 exe 为
  `5763b767b5da3bad07a9f049986cc6ee9324133579fc9721592aeb66d41ac93b`。旧应用真实启动、
  抓到带「新版本 1.21.4 已备好／重启更新」的横幅；点击前暂存的安装器副本与公开 1.21.4
  安装器逐字节相同。
- 程序化点击「重启更新」后，旧进程退出 0，随后自动重启到新的活动 exe；新 exe 为
  16,936,960 字节，SHA-256
  `b358da99799457503d02e699563367bbd55a63effd6ad0c47db731d8c7727e3f`。用同一公开
  安装器做全新 control 安装得到相同 exe，也得到相同的三份随附文件：
  - `LICENSE.txt`，5,170 字节，`b85ff5ed9853c418c778f9e838d7a454b1b58ead82761670ac037af08d90be6c`；
  - `THIRD_PARTY_NOTICES.txt`，3,048,673 字节，`a5147dd7888414fb4a9d7abba42f1e46cbd318789416b387ac6337b59d6401ac`；
  - `uninstall.exe`，54,183 字节，`269b01b6fa39b34f5732ffb102a9ca7c909053300d8ed5e43d57479d2143c42c`。
- 自动更新后版本为 1.21.4（注册表与运行中活动 exe 核对），上一版 exe 保存在
  `muran.exe.previous`。更新后的两个随附文本和卸载器与官方全新安装的对照文件逐一相同。
- 用 control 安装里的官方 1.21.4 `uninstall.exe /S` 静默卸载，退出 0，安装目录、开始菜单
  快捷方式与 HKCU 卸载登记均消失，隔离聆听数据指纹未变。
- R28 验收后恢复原机快照；独立回读显示记录的全部基线字段（卸载登记、安装目录和文件、快捷方式、
  roaming/local 用户数据指纹、进程列表）与验收前一致，当时真实默认入口仍为原 1.21.2，进程中
  muran 数为 0。`run-01` 的缺辅助模块与 `run-02` 的 harness 空数组 `.Count` 错误是验收脚本
  自身问题，原始失败记录保留；`run-02` 的 `outcome=failed` 不作为通过依据。修正脚本后未改
  产品、未重跑发布，`run-03` 是正式验收记录。
- 范围限制：这是已安装真实 1.21.2 的原机可逆验收，不是 clean-VM 或全量失败域测试；没有
  进行 Authenticode 签名，当时也没有完成真实默认入口切换到 1.21.4。其他尚未覆盖的失败分支与
  总目标的剩余范围仍以任务树和各证据报告为准。

## 命令（已使用的历史记录）

- 正式构建（计轮次）：把冻结提交上的 `native-v1.21.4` 标签推到
  `https://github.com/Ck-epsilon/muran.git`，触发一次
  `.github/workflows/native-release.yml`，在其中构建、测试、签名、上传草稿、复验并发布。
  RC1 用 `git push origin refs/tags/native-v1.21.4`，失败。RC2 用一次
  `git push --force-with-lease=refs/tags/native-v1.21.4:3059c0921d806502f0504215fb7bbb2d199feaa6 origin refs/tags/native-v1.21.4`
  把 RC1 留下且未生成资产的同名标签更正到候选；**两轮均已使用，不再运行这些命令**。
  已发布的旧标签未移动。
- 发布后只读检查：`.\scripts\native-release\Get-NativeReleaseMetadata.ps1 -Tag native-v1.21.4`；
  `.\scripts\native-release\New-NativeThirdPartyNotices.ps1 -Check`。
- 构建前测试：在 `native\` 执行 `cargo test --locked update::` 与
  `cargo test --locked --features native-updater update::`；CI 在正式构建前另跑两种完整锁定
  测试矩阵。格式检查为 `cargo fmt --all -- --check`。
- 发布资产验收：
  `scripts/native-release/Test-NativeReleaseBundle.ps1 -Version 1.21.4 -Repository Ck-epsilon/muran -BundleDirectory <下载目录>`，
  以及独立验签器。实际签名包的结果见上。

## 正式构建的输入

- 最终标签提交 `647fe84736910aaaae55f18c2cf583bd8b761675`。RC2 的字节敏感输入来自
  `4f51f8fa2e012160079ee707464f451636ecb2d0`；其后的提交只更新发布记录和说明文档，不改
  可执行文件、安装器脚本、许可、通知或锁文件输入。
- `native/Cargo.lock` SHA-256
  `9f7d76cfe44eec0b46f288cf4ec76c054a43cf4846c36961af4496a3e206a204`；
  `native/THIRD_PARTY_NOTICES.txt` 为 3,048,673 字节，SHA-256
  `a5147dd7888414fb4a9d7abba42f1e46cbd318789416b387ac6337b59d6401ac`。
- 工具链版本：本地核对为 rustc 1.100.1 (20ddd0171 2026-11-25)、cargo 1.100.1
  (3acc79c0c 2026-11-05)；正式工作流使用 windows-latest 与 `dtolnay/rust-toolchain@stable`。

## 回滚点

- 上一版产物：GitHub Release `native-v1.21.3`（含包与 `.sig`、更新清单）；发布记录
  `https://github.com/Ck-epsilon/muran/releases/tag/native-v1.21.3`。
- 上一版源码：标签 `native-v1.21.3`，提交 `e436b0665c89c90e18936ab397189c1b6163e872`；
  旧发布仓库另保留在同仓标签中，不在本轮移动或删除。

## RC 计数

已用轮次：2 / 2（RC1 失败；RC2 成功）。没有第 3 轮。

| 轮次 | 开始时间 | 构建命令 | 源码哈希 | 结果 | 产物与哈希 | 阻断缺陷 |
|---|---|---|---|---|---|---|
| RC1 | 2026-12-26 13:22:52 +08:00 发出；工作流 05:22:58Z 创建，05:23:54Z 结束 | `git push origin refs/tags/native-v1.21.4` | `3059c0921d806502f0504215fb7bbb2d199feaa6` | 失败：run [51902466117](https://github.com/Ck-epsilon/muran/actions/runs/51902466117)，第 7 步元数据预检 | 未生成产物；第 8–18 步全部 skipped，无 Release | Windows 检出 `core.autocrlf=true` 把 LF 的 LICENSE/通知等改成 CRLF。第 7 步期望 `b85ff5ed…90be6c`，实际得到 `6db9f8c3…301b28`；未开始编译或签名。 |
| RC2 | 2026-12-26 13:38 +08:00 发出；run 05:38:26Z 开始，05:53:53Z 成功 | `git push --force-with-lease=refs/tags/native-v1.21.4:3059c0921d806502f0504215fb7bbb2d199feaa6 origin refs/tags/native-v1.21.4`（仅用一次） | 标签最终指向 `647fe84736910aaaae55f18c2cf583bd8b761675`；字节输入来自 `4f51f8fa2e012160079ee707464f451636ecb2d0` | **成功**：run [51904064919](https://github.com/Ck-epsilon/muran/actions/runs/51904064919)，发布于 05:52:57Z | 五个公开资产，安装器 10,481,946 字节，SHA-256 `5f5bec…bcc6f0`；完整表见上 | 无。修复 `.gitattributes`/LF 字节输入与预登记文档；独立只读复核确认无遗留阻断。 |

## R28 验收时点状态

2026-12-26 的 1.21.4 正式发布、公开资产校验、独立验签、真实 1.21.2→1.21.4 自动更新、
随附文件与新包卸载验收均已完成；R28 结束时本机已恢复原 1.21.2 快照。发布轮次已用尽，
不能再发布第三轮。该发布结论只覆盖上述正式包与其验收范围；R28 时点的真实默认入口仍是
1.21.2，未复测的失败域及总目标的其他未完成项不能由此宣称完成。后续只改文档时不得重建
或移动 `native-v1.21.4` 标签。

## 后续状态：R29 真实默认入口切换（2026-12-26）

R28 验收后，R29 用同一个已封存的公开安装器对真实默认入口执行一次 `/S` 安装（退出码 0），
再经真实开始菜单快捷方式无参数首启正式 1.21.4，记录到窗口响应和正常退出码 0。回读
HKCU 卸载登记 `DisplayVersion=1.21.4`；活动程序 SHA-256
`b358da99799457503d02e699563367bbd55a63effd6ad0c47db731d8c7727e3f`，旧的原生 1.21.2
保存在 `muran.exe.previous`。真实主档的 76 条记录身份保留，只有本次正常聆听条目的
时长与进度增长；R29 的备份沙箱复验了回滚材料副本，但**没有对真实安装执行完整回滚**。
首启是程序化捕获和正常退出，不是人工键鼠、可听输出或全部功能路径的验收。

本次是正式安装器的真实切换，不是旧 Tauri 2 的自动迁移；正式更新器的篡改、错签、旧清单
重放等在线负例仍未验证。详证和封存清单见
`native-repair-evidence/r26/final-cutover-r29/report.md` 与该目录的 `manifest.sha256`
（888 行，SHA-256 `dcebd7f7747f4e4714cd5476ec80067bd81afd16093e7e799afc3e2a073af2ce`）。
