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
  RC1 命令是 `git push origin refs/tags/native-v1.21.4`（已用，失败）。RC2 只能把本轮
  RC1 留下的、未生成任何发布资产的同名标签用 `--force-with-lease` 更正到新候选一次：
  `git push --force-with-lease=refs/tags/native-v1.21.4:3059c0921d806502f0504215fb7bbb2d199feaa6 origin refs/tags/native-v1.21.4`。
  已发布的旧标签不动。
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
- 冒烟：从已发布资产重装 1.21.4，核对版本和四个随包文件；从本机正式已安装的 1.21.2
  走真实更新检查与签名安装，核对 active 版本、旧进程和数据保留；静默卸载核对只移除
  安装目录。
  结果与日志另记于 `native-repair-evidence\r26\licensed-1-21-4-r28\`。

## 正式构建的输入

- RC2 源码基线：提交 `4f51f8fa2e012160079ee707464f451636ecb2d0`（固定字节敏感输入的 LF
  检出，按新锁文件字节刷新通知头和固定哈希）。其后 `05ce3cb` 与 `53d313e` 仅更新发布
  记录和说明文档（包括修正预检文档对 SOURCES.json、CSV 校验范围的过宽表述），不改
  可执行文件、安装器脚本、许可、通知或锁文件输入。标签将指向包含这些文档的最终提交。
- 依赖锁文件哈希：`native/Cargo.lock` SHA-256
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

已用轮次：1 / 2（RC1 失败；RC2 已预登记，尚未发出）

| 轮次 | 开始时间 | 构建命令 | 源码哈希 | 结果 | 产物与哈希 | 阻断缺陷 |
|---|---|---|---|---|---|---|
| RC1 | 2026-12-26 13:22:52 +08:00 发出；工作流 05:22:58Z 创建，05:23:54Z 结束 | `git push origin refs/tags/native-v1.21.4` | `3059c0921d806502f0504215fb7bbb2d199feaa6` | 失败：run [51902466117](https://github.com/Ck-epsilon/muran/actions/runs/51902466117)，第 7 步元数据预检 | 未生成产物；第 8–18 步全部 skipped，无 Release | Windows 检出 `core.autocrlf=true` 把 LF 的 LICENSE/通知等改成 CRLF。第 7 步期望 `b85ff5ed…90be6c`，实际得到 `6db9f8c3…301b28`；未开始编译或签名。 |
| RC2 | 2026-12-26 13:32 +08:00 预登记；尚未发出 | `git push --force-with-lease=refs/tags/native-v1.21.4:3059c0921d806502f0504215fb7bbb2d199feaa6 origin refs/tags/native-v1.21.4` | `4f51f8fa2e012160079ee707464f451636ecb2d0`（其后仅发布记录与说明文档） | 待发出 | 待构建 | 已批量修复：`.gitattributes` 固定全部字节校验输入为 LF；锁文件规范为 LF 并重生成通知头。独立只读复核未发现确定阻断，指出的文档范围表述已更正。 |

## 当前状态

进行中。RC1 已失败并用掉 1 轮；未生成可交付产物，未创建 Release 或签名。RC2 已预登记
并通过独立只读复核（未发现确定阻断）；待最终克隆预检后按上表命令发出一次。发出前不
宣称正式包、签名或正式许可交付已验收。
