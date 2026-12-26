# 发布记录：幕间原生版

## 交付版本

- 版本号：1.21.4
- 交付范围：Windows x64 原生版的 per-user 安装器、安装器签名及校验和、`latest-native.json`
  原生更新源，以及为旧客户端保留的 `latest.json` 副本；安装器随附 adopted MITNC-1.0
  `LICENSE.txt` 与完整原生第三方通知。既有 `native-v1.21.3` 及更早的发布、标签和历史包
  不重写、不补发。
- 交付给谁：GitHub `Ck-epsilon/muran` 的 Windows x64 原生版用户，包括从已安装原生版走
  签名自动更新通道的用户。该候选轮到新版本号，不能复用旧的 `native-v1.21.3` 标签。

## 命令

- 正式构建（计轮次的）：把冻结提交上的 `native-v1.21.4` 标签推到
  `https://github.com/Ck-epsilon/muran.git`；该次推送触发一次
  `.github/workflows/native-release.yml`，在其中构建、测试、签名、上传草稿、复验并发布。
- 开发用（不计轮次）——检查：`.\scripts\native-release\Get-NativeReleaseMetadata.ps1 -Tag native-v1.21.4`；
  `.\scripts\native-release\New-NativeThirdPartyNotices.ps1 -Check`。
- 开发用（不计轮次）——测试：在 `native\` 目录执行 `cargo test --locked update::` 与
  `cargo test --locked --features native-updater update::`（在版本变更上做受影响模块检查；
  CI 在正式构建前另跑两种完整锁定测试矩阵）。
- 开发用（不计轮次）——类型检查 / lint：在 `native\` 目录执行
  `cargo fmt --all -- --check`。
- 开发用（不计轮次）——调试构建 / 本地运行：本轮不重新构建本地安装器。R27 曾对
  1.21.3、旧通知字节的未签名 test-mode 安装器验证同类安装流程与通知形态，仅作为历史
  边界参考；1.21.4 的版本和通知字节已改变，该记录不替代本轮正式签名包验收。
- 验收：`scripts/native-release/Test-NativeReleaseBundle.ps1 -Version 1.21.4 -Repository Ck-epsilon/muran -BundleDirectory <下载目录>`
  核验实际下载的五个资产；并用独立验签器核对安装器签名、签名内版本与公钥。
- 冒烟：从已发布资产重装 1.21.4，核对版本和四个随包文件；从正式已安装的 1.21.3 走真实
  更新检查与签名安装，核对 active 版本、旧进程和数据保留；静默卸载核对只移除安装目录。
  结果与日志另记于 `native-repair-evidence\r26\licensed-1-21-4-r28\`。

## 正式构建的输入

- 源码：提交 `b7f394d437abd2493a7471ae5c81b95b6309d9e6`（1.21.4 版本绑定、通知字节与文档）。
  该提交之后只更正 `scripts/native-release/README.md` 的过时快照来源说明并新增本发布记录；
  不改可执行文件、安装器、许可或通知输入。标签将指向包含这些文档提交的那个提交。
- 依赖锁文件哈希：`native/Cargo.lock` SHA-256
  `cae08e0b95f87feb24ff83083847be3bdd8750a3b6c1ef2f2536c652247a008f`；
  `native/THIRD_PARTY_NOTICES.txt` 为 3,048,673 字节，SHA-256
  `959748ac8d8b55fd5ca7806b0efb20c9b5bbb2f676607ea1e384c13eb67a3b3f`。
- 工具链版本：本地核对为 rustc 1.100.1 (20ddd0171 2026-11-25)、cargo 1.100.1
  (3acc79c0c 2026-11-05)；正式工作流使用 windows-latest 与 `dtolnay/rust-toolchain@stable`。

## 回滚点

- 上一版产物：GitHub Release `native-v1.21.3`（含包与 `.sig`、更新清单）；发布记录
  `https://github.com/Ck-epsilon/muran/releases/tag/native-v1.21.3`。
- 上一版源码：标签 `native-v1.21.3`，提交 `e436b0665c89c90e18936ab397189c1b6163e872`；
  旧发布仓库另保留在同仓标签中，不在本轮移动或删除。

## RC 计数

已用轮次：0 / 2（RC1 已预登记，尚未发出）

| 轮次 | 开始时间 | 构建命令 | 源码哈希 | 结果 | 产物与哈希 | 阻断缺陷 |
|---|---|---|---|---|---|---|
| RC1 | 2026-12-26 13:15 +08:00 预登记 | `git push origin refs/tags/native-v1.21.4` | b7f394d437abd2493a7471ae5c81b95b6309d9e6（其后仅文档提交：本发布记录与 scripts/native-release/README.md） | 待发出 | 待构建 | 无 |
| RC2 | | | | | | |

## 当前状态

进行中。RC1 预登记完成，等待独立复核结论后发出；发出前不宣称正式包、签名或正式许可交付已验收。
