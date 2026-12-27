# 发布档案：幕间 · 原生聆听室

> 固定参数，来源于 `.github/workflows/native-release.yml`、`scripts/native-release/README.md`、`RELEASE.md` 和现有发布工具；2026-12-27 核对。
> 每个版本的交付范围、候选提交、V 计数和结果写在 `RELEASE.md`。

## 身份与位置

- 项目：幕间（GitHub `Ck-epsilon/muran`）原生 Rust Windows 播放器
- 交付对象 / 平台：Windows x64 用户；per-user NSIS 安装器，无需管理员权限
- 规范 main 工作树（本机绝对路径）：`E:\workspaces\muran`
- 主分支：`main`
- 维护者：Ck-epsilon

## 版本与标签

- 版本号来源（所有必须同步的文件）：
  - `native/Cargo.toml` 的 `[package] version`；`native/Cargo.lock` 的 `muran-native` 块
  - `native/packaging/windows/installer.nsi` 的 `APP_VERSION`
  - `native/packaging/windows/README.md` 的 `/DAPP_VERSION=` 示例和安装器文件名
  - `native/src/update/mod.rs` 的打包版本一致性测试
  - `native/THIRD_PARTY_NOTICES.txt`（由 `New-NativeThirdPartyNotices.ps1` 重新生成，更新 `scripts/native-release/Get-NativeReleaseMetadata.ps1` 的固定 SHA-256）
  - 随包文档与当前版本说明：`README.md`、`docs/使用与迁移.md`、`docs/原生第三方通知.md`、`docs/第三方组件.md`；`scripts/native-release/README.md` 中的通知版本说明；`RELEASE.md` 的本次记录
  - `RELEASE_PROFILE.md` 自身（如本次修正其事实）
- 下一版本规则：取 GitHub `/repos/Ck-epsilon/muran/releases/latest` 的稳定原生标签 `native-vX.Y.Z`，只将 `PATCH` 加一（本次 `1.21.5` → `1.21.6`）；若 latest 不是原生标签、本地/远端 tag 已存在，或需要 MINOR/MAJOR 跳版，则停下请用户给定版本。
- 正式 tag 规则：轻量标签 `native-vX.Y.Z`，指向包含本次版本元数据与发布记录的 `main` 提交；只推一次 `git push origin refs/tags/native-vX.Y.Z`，不得移动、删除或重写旧标签。
- 已发布版本的查询方式：`git ls-remote --tags origin 'refs/tags/native-v*'`；`gh release view native-vX.Y.Z`；`gh api repos/Ck-epsilon/muran/releases/latest --jq .tag_name`。

## 全量验证

- 全量验证的定义：`.github/workflows/native-release.yml` 的 `windows-native-release` job 完整运行一次，包括 tag/元数据与签名预检、`cargo fmt --all -- --check`、`cargo test --locked -- --test-threads=1`、`cargo test --locked --features native-updater -- --test-threads=1`、第三方通知校验、release 构建、NSIS 打包、签名、五项资产本地/草稿读回校验与发布。成功与失败都计一次 V。
- 全量验证命令 / CI job：推送 `native-vX.Y.Z` 标签后自动触发 `.github/workflows/native-release.yml` 的 `windows-native-release` job；不从本地另行发起同一套测试。等价的本地预检查只用定向测试和单项工具，不跑两次完整测试配置。
- 由谁执行（本地 / CI / 发布工作流自动包含）：GitHub Actions（发布工作流自动包含；同一触发既是 V 又是正式构建）。
- 一次全量验证的边界：同一个 tag 触发的单个 `windows-latest` job（两种测试配置、构建、签名、草稿读回和发布步骤合计为一次）；不接受用额外 workflow run、其它 worktree 或本地单独全量来重复计数。
- 结果从哪里读：`gh run view <run-id>` / GitHub Actions job 日志；`headSha` 必须等于本次 tag 指向的提交；发布结果同时读发布 Release 与更新清单。
- 最近结果与源码状态的对应方式：每次在 `RELEASE.md` 的 V 表登记源码提交、时间、run id 和结果；只有覆盖 tag 指向提交的通过结果才有效。只改发布元数据/文档时沿用同一候选在 R 上的有效验证结论，并注明。
- 定向测试映射（改动范围 → 定向命令）：
  - 原生 Rust 行为改动 → 在 `native/` 运行 `cargo fmt --all -- --check`，以及 `cargo test --locked -- <受影响模块过滤> -- --test-threads=1`（必要时再对相关过滤运行 `cargo test --locked --features native-updater -- <过滤> -- --test-threads=1`）
  - 打包版本/发布输入 → `scripts/native-release/Get-NativeReleaseMetadata.ps1 -Tag native-vX.Y.Z`；`scripts/native-release/New-NativeThirdPartyNotices.ps1 -Check`
  - 仅版本与文档元数据 → `Get-NativeReleaseMetadata.ps1`、通知 `-Check`、打包版本一致性测试和 `cargo fmt --all -- --check`
- 不应被当作定向测试的情况：不带过滤地运行整套 `cargo test`，同时运行默认和 `--features native-updater` 两套完整测试，任何 `native-release.yml` tag 触发，或把同一整套测试拆到多个 job/副本再运行。

## 发布入口

- 正式构建 / 发布命令：在发布记录提交后推送轻量标签 `git push origin refs/tags/native-vX.Y.Z`；它触发 `native-release.yml`，自动完成锁定全量验证、release 构建、NSIS 打包、受保护密钥签名、五项资产草稿读回验证与发布。推标签前先推送已记录的 `main` 提交。
- 该入口是否会自动跑全量验证（是 / 否）：是。必须在触发前同时登记 V 行与正式构建行。
- 是否一次调用完成构建 → 签名 → 发布（是 / 否；若不是，写清各步骤及它们是同一次发布还是多个独立入口）：是。
- 正式构建次数：不限；每次正式构建/每轮 tag 触发前都要先登记输入、命令和结果，并如实计 V。
- 构建、签名需要的运行环境或服务（只写变量/secret 名称或环境说明，不写值）：GitHub Actions `windows-latest`、Rust stable、NSIS（工作流可安装）、Node 24、仓库 secrets `TAURI_SIGNING_PRIVATE_KEY` 与 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`；公钥为 `scripts/native-release/native-updater-public-key.txt`，key id `627893B4C1AF4C8E`。本地需要 git 网络访问与 `gh` 登录（当前账号 Ck-epsilon）。
- 产物列表及路径：公开 Release tag `native-vX.Y.Z` 的五个资产 `Muran-Native_X.Y.Z_x64-setup.exe`、`.sig`、`.sha256`、`latest-native.json`、`latest.json`；安装器随包内容来自 `native/LICENSE`、`native/THIRD_PARTY_NOTICES.txt`。本机验证下载目录放在 `E:\muran-relief-work\release-X-Y-Z\public`，不覆盖当前已安装 exe。
- 更新源 / 更新清单及地址：`https://github.com/Ck-epsilon/muran/releases/latest/download/latest-native.json`（原生版原版清单）；为旧 Tauri 客户端保留的同 tag `latest.json` 字节不变。应用内检查地址固定在 `native/src/update/mod.rs`。
- 发布后读回核验步骤：
  1. `gh run list --workflow native-release.yml` 与 `gh run view <run-id> --json ...` 核对 conclusion、headSha、步骤和日志。
  2. `gh api repos/Ck-epsilon/muran/releases/latest --jq .tag_name` 必须等于新 tag；`gh release view native-vX.Y.Z --json isDraft,isPrerelease,assets,url` 核对已发布且恰好五项资产，核对大小与 GitHub 的 sha256 digest。
  3. `gh release download native-vX.Y.Z --dir <隔离目录>`，在下载目录运行 `scripts/native-release/Test-NativeReleaseBundle.ps1 -Version X.Y.Z -Repository Ck-epsilon/muran -BundleDirectory <隔离目录>`；构建并在下载字节上运行 `scripts/native-release/verify-signature/target/release/muran-native-release-verifier.exe --public-key scripts/native-release/native-updater-public-key.txt --signature <sig> --installer <installer> --version X.Y.Z`。
  4. 下载公开 `latest-native.json`，核对 version、平台下载 URL、signature 与一个 `.sig` 文件字节一致；确认 `latest.json` 与 v1.4.0 的 SHA-256 `e5a3e4dfc1643865d6072ad47646f662e4151c083959c8a247f6a779944df787` 相同；确认上一版 Release 及标签未改动。
- 用户入口的更新验收方式（由用户执行，不在本机代替）：现有 1.21.5 正式安装版中，应用约启动 1.8 秒后检查更新；点顶部向下箭头 → 等「新版本 1.21.6 已备好」→ 点「重启更新」，或从 GitHub Release 手动下载并双击安装。更新后确认版本为 1.21.6；验收前只记“已发布，待用户更新验收”，不写“已通过”。

## “进行发布”的授权范围

- 用户在当前 main 集成会话说“进行发布”时，允许执行的标准动作：修改并提交版本号、发布说明与随包/发布文档（发布元数据）；更新并提交 `RELEASE_PROFILE.md` 与本版 `RELEASE.md` 记录；把本次发布所需提交 push 到 `origin` 的 `main`；创建并推送本次正式 tag；触发一次 `native-release.yml` 发布；读回公开更新源、验证并记录结果；回写并推送 RELEASE.md。
- 不得自动执行的动作：修改产品行为、依赖或构建脚本；合并未审核功能分支或解冲突；force push；移动/删除旧 tag 或旧 Release；改密钥、仓库权限、分支保护或 secret；直接在用户机器上安装新版本；在没有停止报告和用户明确同意时发起第三次全量验证；改写已归档的 1.21.5 及更早发布记录。
- 需要再次确认的例外：V2 后仍有阻断而需发起第三次全量验证；上一次发布读回不一致需要重发；需要更改签名/权限/发布基础设施；发布工作流失败后需要超出本档案的重试条件；对已发布 Release 做非新增式修复。

## 回滚

- 上一版可用的产物 / 版本 / tag：`native-v1.21.5`（Release tag 提交 `00ae1487f9da5ac475e26db83571e42bd70d3a06`）；安装器 `Muran-Native_1.21.5_x64-setup.exe` 10,483,746 B，SHA-256 `6dbaee1614e4c9bc0ff71755c3ddd07ef60f22abb346d16fd6e012d951f769eb`，地址 `https://github.com/Ck-epsilon/muran/releases/tag/native-v1.21.5`。
- 回滚步骤：保留旧 Release 和 tag 不重写；用户需要回退时用 1.21.5 公开签名安装器重新安装。是否回退更新源的 latest 指针属于额外决定，另取用户确认。
- 是否已在隔离环境验证过回滚：否（仅保留上一版公开可用的经过记录安装/更新产物；本轮不演练回滚，也不声称回滚已验收）。
