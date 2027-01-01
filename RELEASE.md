# 发布记录：幕间原生版

> 历史记录说明：以下各节是当时实际发布的记录，资产数量、校验脚本行为和附带文件均按当时版本记述。当前发布链已切换为纯原生 Rust 流程，只生成和发布四项资产（安装器、`.sig`、`.sha256`、`latest-native.json`），不再附带旧客户端兼容清单，也不再有旧 Tauri 发布工作流或 Tauri CLI 签名步骤；历史标签、Release 与资产保持原样。

## 1.21.8 发布记录（已发布，待用户更新验收）

> 项目级固定参数见 [RELEASE_PROFILE.md](RELEASE_PROFILE.md)。本版从 0 / 2 开始；1.21.7 及更早记录保持原文。

### 交付版本

- 版本号：**1.21.8**；正式标签 `native-v1.21.8`（轻量）→ 提交 `075eceb1cd011731d8b9d2f8612bb9a9f872ad47`。公开 Release id `506264388`，`published_at=2027-01-01T08:15:30Z`，`draft=false`、`prerelease=false`，仓库 `/releases/latest`。
- 交付范围：Windows x64 原生版 per-user 安装器、安装器签名与校验和、`latest-native.json` 原生更新源，共四项公开资产。安装器随附 MITNC-1.0 `LICENSE.txt` 与完整 306 项原生第三方通知；既有标签、Release 和历史记录不重写、不移动。
- 交付给谁：GitHub `Ck-epsilon/aura-muran` 的 Windows x64 原生版用户，包括已安装 1.21.7、反馈界面缺陷的用户。本版是 1.21.7 之后用于交付六组实际界面缺陷修复的原生补丁发布。
- 本版带入：合入候选 `e3750d0b08e835f15734255a33363706997178ae`（合并提交 `fc30162ea323a7e3b0ce241be85d3e7baa453f76`），修复字幕与跟读 Modal 外框只包空横条、馆藏曲目列表越出滚动视口压住操作栏、调音统计被下一张卡片覆盖、更新横幅遮挡页标题/控件/房间画片、720×500 快捷键帮助裁切且说明不换行，以及馆藏选中行不可见、缩略图无序和目录缺失文案不准确。新增 7 项真实 egui 渲染回归测试，并补齐各模块布局、滚动与优先队列测试；没有新增依赖或改变播放、调音与更新安全行为。
- 依赖与通知：解析图仍为 **306 个外部包**，没有依赖增减；`docs/native-third-party-components.csv` 与 `scripts/native-release/third-party-license-overrides/SOURCES.json` 字节未变。重新生成的通知为 **306 个条目、3,221,761 字节、SHA-256 `639fb2c7e94c4fe5a7f8f0b3d40089f765d01a16f8659f8b2dbeba108f1c84b5`**；变化仅来自应用版本与 `Cargo.lock` 头摘要，正文与条目数不变。

### 起点与发布候选

- main 验证起点 R：`fc30162ea323a7e3b0ce241be85d3e7baa453f76`（`Merge session-c976d6d9-7fcd-4539-b8ae-8c7fe49da0b8 candidate fix-1-21-8-ui into main`）；父提交为 1.21.7 发布结果提交 `4d830201ccea2e0e19e8035d5fa33ffafa7201b2` 与候选 `e3750d0b08e835f15734255a33363706997178ae`，无冲突，R 的树与候选相同。集成在仓库外临时 worktree 验证后以 `--ff-only` 更新本地 main；临时 worktree 与集成分支已清理，原功能分支未动。
- 发布候选提交 S：`77efbe77f9787c0233f9f6703db77d3ffa4fbde4`（`Prepare native 1.21.8 release metadata`），父提交为 R。
- 发布记录提交 C：`075eceb1cd011731d8b9d2f8612bb9a9f872ad47`（`Pre-register native 1.21.8 V2 and build 1`），父提交为 S；只追加本 1.21.8 发布记录，标签 `native-v1.21.8` 指向 C。C 的提交号不能写进自身，本节的 C SHA、运行结果与发布读回由后续只更新 `RELEASE.md` 的回写提交补记；产品、发布元数据与标签均不再改动。
- S 相对 R 只改动 11 个文件：`RELEASE_PROFILE.md`、`docs/原生第三方通知.md`、`docs/第三方组件.md`、`native/Cargo.lock`、`native/Cargo.toml`、`native/THIRD_PARTY_NOTICES.txt`、`native/packaging/windows/README.md`、`native/packaging/windows/installer.nsi`、`native/src/update/mod.rs`（仅打包版本断言）、`scripts/native-release/Get-NativeReleaseMetadata.ps1`、`scripts/native-release/README.md`。没有产品行为、依赖集合或构建脚本改动。
- 独立只读复核：通过，**0 阻断**（复核 S 相对 R 的 11 文件范围、版本与通知哈希、本记录、候选修复 diff；并复跑元数据、通知 `-Check`、两种配置 version 测试、fmt 与 diff 检查）。复核过程中误运行了一次未过滤的默认配置完整 `cargo test`，已按严格计数规则如实计入本版 V1，未将其当作定向测试。非阻断残余风险：Ripples 页未随横幅避让（既有行为，非本次修复范围）；本版证据为无头 egui render shape 断言，真实 DPI/人工鼠标与用户更新验收待完成。
- 候选输入：`native/Cargo.lock` 145,874 字节、SHA-256 `11736bf8864c17114960e996059db5fc3b609dabdad74353485fcf825462fac4`；`native/THIRD_PARTY_NOTICES.txt` 3,221,761 字节、SHA-256 `639fb2c7e94c4fe5a7f8f0b3d40089f765d01a16f8659f8b2dbeba108f1c84b5`。
- 工具链：本地 rustc 1.100.1 (20ddd0171 2026-11-25)、cargo 1.100.1 (3acc79c0c 2026-11-05)；正式工作流在 GitHub Actions `windows-latest` 上以 `dtolnay/rust-toolchain@stable` 执行。

### 命令

- 全量验证（V，计次数）：V1 为复核时在 S 上误运行的未过滤默认配置 `cargo test --locked -- --test-threads=1`（已通过并如实计入）；V2 为 `git push origin refs/tags/native-v1.21.8` 触发 `.github/workflows/native-release.yml` 的 `windows-native-release` job，同一触发同时是正式构建和发布，执行两种锁定配置的完整测试、构建、签名与发布（见 V 表与正式构建表）。
- 定向测试（不计 V；实际执行）：候选 `e3750d0` 上 `cargo test --locked -- app:: -- --test-threads=1` 49 passed（含 7 项真实渲染回归），`pages::tests` 27、`tuner::tests` 6、`shortcuts_help::tests` 10、`art::tests` 16、`update::` 90，均 0 failed；`cargo fmt --all -- --check` 与 `git diff --check` 通过。集成结果 R 上重跑 `app::` 49、`pages::tests` 27、`tuner::tests` 6、`shortcuts_help::tests` 10、`art::tests` 16，均 0 failed，格式与差异检查通过；R 的树与候选相同。
- S 上定向检查：`Get-NativeReleaseMetadata.ps1 -Tag native-v1.21.8` 退出 0（Version 1.21.8、InstallerName `Muran-Native_1.21.8_x64-setup.exe`）；`New-NativeThirdPartyNotices.ps1 -Check` 输出 `THIRD-PARTY NOTICES MATCH: 306 entries, 3221761 bytes, SHA-256 639fb2c7e94c4fe5a7f8f0b3d40089f765d01a16f8659f8b2dbeba108f1c84b5`；`cargo test --locked -- version -- --test-threads=1` 与 `cargo test --locked --features native-updater -- version -- --test-threads=1` 各 12 passed；`cargo fmt --all -- --check` 退出 0；`git diff --check` 退出 0。
- 正式构建（本轮命令，不计次数）：`git push origin refs/tags/native-v1.21.8`；它触发一次 `native-release.yml`，包含两种锁定全量验证、release 构建、NSIS 打包、原生 Rust 签名、四项资产草稿下载复核与发布。
- 验收：发布后核对公开最新 tag 与四项资产，下载到 E 盘隔离临时目录运行 `Test-NativeReleaseBundle.ps1 -Version 1.21.8 -Repository Ck-epsilon/aura-muran -BundleDirectory <下载目录>`，再用独立验签器核对安装器 `.sig`、版本与公钥；同时核对公开 `latest-native.json`、核对上一版 `native-v1.21.7` 的标签、Release 与资产摘要未被改动。
- 冒烟：工作流内的本地资产检查与草稿下载复验；发布后的公开读回。用户本人通过 1.21.7 的应用内更新入口（顶部向下箭头 → 重启更新）或从 GitHub Release 手动下载安装完成验收；本机不代用户安装。

### 全量验证预算

已用次数：2 / 2（V1 已用于复核时未预登记的完整默认配置测试并如实计入；V2 已通过，与正式构建第 1 次为同一标签触发）

| 轮次 | 发起时间 | 源码提交 / 哈希 | 全量验证命令或 CI job | 结果 | 阻断缺陷 / 后续 |
|---|---|---|---|---|---|
| V1 | 2027-01-01 15:50:48 +08:00 开始，15:53:23 +08:00 结束（复核者误运行，**未预登记**；已如实计入） | S `77efbe77f9787c0233f9f6703db77d3ffa4fbde4`（工作树仅多出 RELEASE.md 预登记草稿；测试期间 HEAD 未变） | `cd native; cargo test --locked -- --test-threads=1`（未过滤的默认配置完整测试；不是发布入口） | **通过**：524 passed / 0 failed / 1 ignored（525 项），退出码 0，测试耗时 153.19s；未运行 updater 配置、构建、签名或发布 | 无阻断；但为未预登记的非定向大范围运行，按严格规则计入 V1，未当作定向测试。V2 标签触发将执行完整的发布入口全量验证 |
| V2 | 2027-01-01 16:02:47 +08:00 推送（16:01 已预登记；workflow createdAt `08:02:52Z`） | C `075eceb1cd011731d8b9d2f8612bb9a9f872ad47`（由 S 仅追加本发布记录） | `git push origin refs/tags/native-v1.21.8` → `.github/workflows/native-release.yml` / `windows-native-release`，同一次 run 的两种锁定测试配置与后续构建/签名/发布步骤合计为一次 | **通过**：run [53110476029](https://github.com/Ck-epsilon/aura-muran/actions/runs/53110476029)，completed / success，`08:02:52Z`–`08:16:08Z`，headSha=C；两种锁定测试配置各 524 passed / 0 failed / 1 ignored（各 525 项） | 无阻断；通知校验通过；唯一 annotation 是 actions 的 Node.js 20 弃用提示，不影响结果 |
| V3（仅在停止报告后经用户明确同意时填） | 未使用 | — | — | — | — |

### 正式构建记录（次数不限，每次发出前先增加一行并填写输入）

| 序号 | 发起时间 | 构建命令 | 源码提交 / 哈希 | 锁文件哈希 / 工具链 | 结果 | 产物与哈希 | 验收 / 冒烟 | 阻断缺陷 / 后续 |
|---|---|---|---|---|---|---|---|---|
| 1 | 2027-01-01 16:02:47 +08:00 推送（15:46 预登记，V2 改记；`08:02:52Z` workflow created） | `git push origin refs/tags/native-v1.21.8` | C `075eceb1cd731d8b9d2f8612bb9a9f872ad47` | `11736bf8864c17114960e996059db5fc3b609dabdad74353485fcf825462fac4` / rustc 1.100.1、cargo 1.100.1 | **成功**：run 53110476029，`08:02:52Z`–`08:16:08Z`（job 13m13s），conclusion=success | 安装器 `Muran-Native_1.21.8_x64-setup.exe` 10,591,714 B，SHA-256 `8e9aed633d9723c80b0ea25b2ed6b7b2717eb6708f9a5e1c9cb3244829e3395f`；`.sig` 460 B，SHA-256 `dd6255a079da26d731d401cb462614a8efab4a653828f8ed1a67ad8ba6f16d7b`；`.sha256` 100 B，SHA-256 `9c7e62c175e9ed85a460d59affa768156f2a6920e326a8d7ff73062ffe0aa3aa`；`latest-native.json` 865 B，SHA-256 `4ac4f57023debde2e6b64f8ff6a76d86f0c04d85cb3a36aaf2cd672372767211` | `Test-NativeReleaseBundle.ps1` 三项 VALID（子进程退出 0）；独立验签器 `VERIFIED installer=… bytes=10591714 version=1.21.8 key_id=627893B4C1AF4C8E`，退出 0；公开 `latest-native.json` 读回 version=1.21.8 | 无 |
| 2 | 未使用 | — | — | — | — | — | — | — |

### 回滚点

- 上一版产物：`native-v1.21.7`；安装器 `Muran-Native_1.21.7_x64-setup.exe` 10,590,094 B，SHA-256 `97278661c64e03cf148879815fdc9ace801b9e3a559d6cc4c9f26706b9d8b0c3`，<https://github.com/Ck-epsilon/aura-muran/releases/tag/native-v1.21.7>。发布后核对四项资产摘要与标签未变。
- 上一版源码：`native-v1.21.7` 标签提交 `8006b9f086f7bea496b4b1b26b44c8f5de3d3e39`。回退是在用户需要时用 1.21.7 公开签名安装器重装；不移动、不重写旧标签或 Release。回滚未在隔离环境演练。

### 公开读回与用户更新验收

- GitHub Actions：[run 53110476029](https://github.com/Ck-epsilon/aura-muran/actions/runs/53110476029)，`status=completed`、`conclusion=success`、`headSha=075eceb1cd011731d8b9d2f8612bb9a9f872ad47`；job `164463051790`（windows-native-release）耗时 13m13s、全部步骤成功。两种锁定测试配置各 524 passed / 0 failed / 1 ignored（08:08:26Z、08:10:22Z，各 525 项）；通知校验 `THIRD-PARTY NOTICES MATCH: 306 entries, 3221761 bytes, SHA-256 639fb2c7e94c4fe5a7f8f0b3d40089f765d01a16f8659f8b2dbeba108f1c84b5`；唯一 annotation 是 actions 的 Node.js 20 弃用提示。
- 公开状态：`gh api repos/Ck-epsilon/aura-muran/releases/tags/native-v1.21.8` 返回 `id=506264388`、`draft=false`、`prerelease=false`、`published_at=2027-01-01T08:15:30Z`，<https://github.com/Ck-epsilon/aura-muran/releases/tag/native-v1.21.8>；`releases/latest` 的 tag 为 `native-v1.21.8`；远端 `native-v1.21.8` 指向 C。
- 公开四项资产（下载后实测，与 API digest 一致）：安装器 10,591,714 B / SHA-256 `8e9aed633d9723c80b0ea25b2ed6b7b2717eb6708f9a5e1c9cb3244829e3395f`；`.sig` 460 B / `dd6255a079da26d731d401cb462614a8efab4a653828f8ed1a67ad8ba6f16d7b`；`.sha256` 100 B / `9c7e62c175e9ed85a460d59affa768156f2a6920e326a8d7ff73062ffe0aa3aa`（内容为安装器哈希与文件名）；`latest-native.json` 865 B / `4ac4f57023debde2e6b64f8ff6a76d86f0c04d85cb3a36aaf2cd672372767211`（`version=1.21.8`、`pub_date=2027-01-01T08:15:19Z`、平台键 `windows-x86_64-nsis`、URL 指向本 tag 安装器，manifest signature 与 `.sig` 去空白后逐字一致）。
- 公开读回：四项资产下载到 E 盘隔离临时目录 `E:\aura\tmp\release-1-21-8\public`（用后已清理）；`Test-NativeReleaseBundle.ps1 -Version 1.21.8 -Repository Ck-epsilon/aura-muran -BundleDirectory <目录>` 以子进程运行，输出三项 `VALID`（bundle、installer SHA256、manifest signature），退出码 0；独立验签器 `muran-native-release-verifier.exe` 输出 `VERIFIED installer=… bytes=10591714 version=1.21.8 key_id=627893B4C1AF4C8E`，退出码 0；公开更新源 `https://github.com/Ck-epsilon/aura-muran/releases/latest/download/latest-native.json` 下载后为 865 B / SHA-256 `4ac4f57023debde2e6b64f8ff6a76d86f0c04d85cb3a36aaf2cd672372767211`，与 Release 资产逐字节相同。上一版 `native-v1.21.7` 基线未变：tag 仍为 `8006b9f086f7bea496b4b1b26b44c8f5de3d3e39`，Release id `506183408`、`published_at=2027-01-01T06:06:36Z`，四项资产字节与 SHA-256 均与发布前基线一致。
- 用户更新入口及结果：待用户通过 1.21.7 的顶部更新箭头（应用内更新）或 GitHub Release 手动安装 1.21.8 后验收；当前不写成已通过，也未代替用户在机器上安装。

### 当前状态

已发布，待用户更新验收

说明：本版从 0 / 2 开始；V1 已用于独立复核时未预登记的非定向完整默认配置测试（已通过并如实计入），V2 与正式构建第 1 次由同一次标签推送触发并成功；本版 V 预算已用 2 / 2，不发起第三次全量验证。发布的公开读回与四项资产校验已完成，用户仍须通过 1.21.7 的应用内更新入口或手动安装完成验收；在用户反馈更新成功前不改为「已通过」。

---

## 1.21.7 发布记录（已发布，待用户更新验收）

> 项目级固定参数见 [RELEASE_PROFILE.md](RELEASE_PROFILE.md)。本版从 0 / 2 开始；1.21.6 及更早记录保持原文。

### 交付版本

- 版本号：**1.21.7**；正式标签 `native-v1.21.7`（轻量）→ 提交 `8006b9f086f7bea496b4b1b26b44c8f5de3d3e39`。公开 Release id `506183408`，`published_at=2027-01-01T06:06:36Z`，`draft=false`、`prerelease=false`，仓库 `/releases/latest`。
- 交付范围：Windows x64 原生版 per-user 安装器、安装器签名与校验和、`latest-native.json` 原生更新源，共四项公开资产。安装器随附 MITNC-1.0 `LICENSE.txt` 与完整 306 项原生第三方通知；既有标签、Release 和历史记录不重写、不移动。
- 交付给谁：GitHub `Ck-epsilon/aura-muran` 的 Windows x64 原生版用户，包括已安装 1.21.6、等待应用内更新的用户。本版是 1.21.6 之后的原生补丁发布。
- 本版带入：合入候选 `0854a0a5dcaffef12f8d3ed6e17656aad7eddb83`，包括移除旧 Tauri 宿主、旧发布工作流与残留并迁入仍编译的后端模块、改用原生 Rust 签名器；修正 720×500 聆听室布局、悬浮字幕、托盘与启动窗口、标题持久化及删除文案；改善馆藏、收件台、偏好与快捷键帮助的反馈和无障碍语义，并启用系统剪贴板与 Windows UI Automation；区分更新失败类别，允许在已校验安装包保留时只重试安装；重写中文产品 README 并新增完整英文版（当前应用界面仍为简体中文）。这两笔候选提交已在本地 main 无冲突集成，集成结果树与候选一致。
- 依赖与通知：候选为 eframe 启用 `clipboard`、`accesskit` 特性，锁定解析图从 296 个外部包增至 **306 个**；本版新增 10 个包，其中 `accesskit_consumer 0.39.3`、`accesskit_windows 0.35.3`、`accesskit_winit 0.34.3` 与 `clipboard-win 5.5.1` 的归档缺少许可文件，已按精确上游提交补齐并按来源索引固定。重新生成的通知为 **306 个条目、3,221,761 字节、SHA-256 `b805490ee9f2e5bdffe9cafe2ce72c8929e6ddd728a15d94c4d97d742492c524`**；CSV 306 行、56,970 字节、SHA-256 `3f88af9a7adaa90a521c4bd96bc71ffa50a103c386708b716747dd2319c8b9de`；`SOURCES.json` 18,228 字节、SHA-256 `311ec86f1441412755f01c6c76346e4460fa752f3eee9c66a26d233263512bcf`（28 条来源、45 份文件副本）。

### 起点与发布候选

- main 验证起点 R：`86f928f140b5e9869963dd7f824e72082ca29dd2`（`Merge session-c976d6d9-7fcd-4539-b8ae-8c7fe49da0b8 candidate into main`）；父提交为 1.21.6 发布记录提交 `849e41fe31896bcdb6cc742f712220f18d7b96b9` 与候选 `0854a0a5dcaffef12f8d3ed6e17656aad7eddb83`，无冲突，R 的树与候选相同。
- 发布候选提交 S：`f61db820fe74c896d353962d8baf08ef012dc30d`（`Prepare native 1.21.7 release metadata`），父提交为 R。
- 发布记录提交 C：`8006b9f086f7bea496b4b1b26b44c8f5de3d3e39`（`Pre-register native 1.21.7 V1 and build 1`），父提交为 S；只追加本 1.21.7 发布记录，标签 `native-v1.21.7` 指向 C。
- S 相对 R 只改动 24 个文件：`RELEASE_PROFILE.md`、`docs/native-third-party-components.csv`、`docs/原生第三方通知.md`、`docs/第三方组件.md`、`docs/许可.md`、`native/Cargo.lock`、`native/Cargo.toml`、`native/THIRD_PARTY_NOTICES.txt`、`native/packaging/windows/README.md`、`native/packaging/windows/installer.nsi`、`native/src/update/mod.rs`（仅打包版本断言）、`scripts/native-release/Get-NativeReleaseMetadata.ps1`、`scripts/native-release/README.md`、`scripts/native-release/third-party-license-overrides/SOURCES.json`，以及新增的 4 个来源目录下 10 份上游许可副本。没有产品行为、依赖集合或构建脚本改动。
- 独立只读复核：复核 S 的文件范围、版本一致性、通知/CSV/SOURCES 实文件哈希与计数、补充许可来源及发布预检，结论为通过（0 个阻断项）。复核本身未运行完整测试/构建或重取全部旧上游 URL（V1 已执行完整测试与构建）；复核指出旧依赖 `ttf-parser` 归档中的测试夹具文件 `tests/fonts/colr_1_LICENSE` 不在当前许可命名规则内，非本版新增依赖或 S 引入，保留给维护者/法务判断。
- 候选输入：`native/Cargo.lock` SHA-256 `0a40069220efe8bba24b47f5cb8fec473fb93a43b7d408e22ffcff0b9df8fd32`；`native/THIRD_PARTY_NOTICES.txt` 3,221,761 字节、SHA-256 `b805490ee9f2e5bdffe9cafe2ce72c8929e6ddd728a15d94c4d97d742492c524`。
- 工具链：rustc 1.100.1、cargo 1.100.1；正式工作流在 GitHub Actions `windows-latest` 上以 `dtolnay/rust-toolchain@stable` 执行。

### 命令

- 全量验证（V，计次数）：`git push origin refs/tags/native-v1.21.7` 触发 `.github/workflows/native-release.yml` 的 `windows-native-release` job；同一触发同时是正式构建和发布，执行两种锁定配置的完整测试、构建、签名与发布（见 V 表与正式构建表）。
- 定向测试（不计 V；在 S 上实际执行）：`Get-NativeReleaseMetadata.ps1 -Tag native-v1.21.7` 退出 0；`New-NativeThirdPartyNotices.ps1 -Check` 输出 `THIRD-PARTY NOTICES MATCH: 306 entries, 3221761 bytes, SHA-256 b805490ee9f2e5bdffe9cafe2ce72c8929e6ddd728a15d94c4d97d742492c524`；`cargo fmt --manifest-path native/Cargo.toml --all -- --check` 退出 0；`git diff --check` 退出 0；`cargo test --locked -- version -- --test-threads=1` 与 `cargo test --locked --features native-updater -- version -- --test-threads=1` 各 12 passed；Python 3.15.3 + packaging 26.4 成功解析 CSV 中全部 306 个归一化许可表达式。
- R 的验证证据（本轮未重跑）：候选验证时原生二进制测试 507 passed / 0 failed / 1 ignored，`cargo fmt --check` 通过；R 与候选树一致，README 为纯文档改动。未把这份证据计作本版 V。
- 正式构建（本轮命令，不计次数）：`git push origin refs/tags/native-v1.21.7`；它触发一次 `native-release.yml`，包含两种锁定全量验证、release 构建、NSIS 打包、原生 Rust 签名、四项资产草稿下载复核与发布。
- 验收：发布后核对公开最新 tag 与四项资产，下载到 E 盘临时目录运行 `Test-NativeReleaseBundle.ps1 -Version 1.21.7 -Repository Ck-epsilon/aura-muran -BundleDirectory <下载目录>`，再用独立验签器核对安装器 `.sig`、版本与公钥；同时核对公开 `latest-native.json`、上一版 `native-v1.21.6` 的资产与 digest 未被改动。
- 冒烟：工作流内的本地资产检查与草稿下载复验；发布后的公开读回。用户本人通过 1.21.6 的应用内更新入口（顶部向下箭头 → 重启更新）或从 GitHub Release 手动下载安装完成验收；本机不代用户安装。

### 全量验证预算

已用次数：1 / 2（V1 已执行并通过；与正式构建第 1 次为同一次标签触发）

| 轮次 | 发起时间 | 源码提交 / 哈希 | 全量验证命令或 CI job | 结果 | 阻断缺陷 / 后续 |
|---|---|---|---|---|---|
| V1 | 2027-01-01 13:51:47 +08:00（05:51:47Z；推送前已预登记） | `8006b9f086f7bea496b4b1b26b44c8f5de3d3e39`（标签 `native-v1.21.7` 指向的 C，由 S `f61db820` 仅追加本发布记录） | `git push origin refs/tags/native-v1.21.7` → `.github/workflows/native-release.yml` / `windows-native-release`，同一次 run 的两种锁定测试配置与后续构建/签名/发布步骤合计为一次 | **通过**：run [53096925308](https://github.com/Ck-epsilon/aura-muran/actions/runs/53096925308)，completed / success，05:51:47Z–06:07:22Z；`cargo test --locked -- --test-threads=1` 与 `cargo test --locked --features native-updater -- --test-threads=1` 各 507 passed / 0 failed / 1 ignored（各 508 项），通知校验 306 entries / 3221761 bytes / SHA-256 b805490ee9f2e5bdffe9cafe2ce72c8929e6ddd728a15d94c4d97d742492c524；全部步骤成功 | 无阻断；唯一 annotation 是 actions 的 Node.js 20 弃用提示，不影响结果 |
| V2 | 未使用 | — | — | — | — |
| V3（仅在停止报告后经用户明确同意时填） | 未使用 | — | — | — | — |

### 正式构建记录（次数不限，每次发出前先增加一行并填写输入）

| 序号 | 发起时间 | 构建命令 | 源码提交 / 哈希 | 锁文件哈希 / 工具链 | 结果 | 产物与哈希 | 验收 / 冒烟 | 阻断缺陷 / 后续 |
|---|---|---|---|---|---|---|---|---|
| 1 | 2027-01-01 13:51:47 +08:00（05:51:47Z；推送前预登记） | `git push origin refs/tags/native-v1.21.7` | `8006b9f086f7bea496b4b1b26b44c8f5de3d3e39`（C） | `0a40069220efe8bba24b47f5cb8fec473fb93a43b7d408e22ffcff0b9df8fd32` / rustc 1.100.1、cargo 1.100.1 | **成功**：workflow run 53096925308，05:51:47Z–06:07:22Z（job 15m32s），conclusion=success | 安装器 10,590,094 B / `97278661c64e03cf148879815fdc9ace801b9e3a559d6cc4c9f26706b9d8b0c3`；`.sig` 460 B / `8fb90dea899ebd3f14f1116aff172b56d8578d9a802bf67bd6c7afa970b97567`；`.sha256` 100 B / `936f9307affe9076f75a7f8192d959eaf7796766e25276ba3ecddabbdde20cbf`；`latest-native.json` 865 B / `88d23f37615e6dcb221d86ad998013fcb73fdf6ea2b9bc77f24e333facb5efc3` | `Test-NativeReleaseBundle.ps1` 三项 VALID；独立验签器 `VERIFIED installer=… bytes=10590094 version=1.21.7 key_id=627893B4C1AF4C8E`，退出 0；公开更新源 `latest-native.json` 读回 version=1.21.7 | 无 |
| 2 | 未使用 | — | — | — | — | — | — | — |

### 回滚点

- 上一版产物：`native-v1.21.6`；安装器 `Muran-Native_1.21.6_x64-setup.exe` 10,516,601 B，SHA-256 `5175cce38e58b3219d325c61eaa3ded6db8a2975c9c2bd26214497574a5c127b`，<https://github.com/Ck-epsilon/aura-muran/releases/tag/native-v1.21.6>。
- 上一版源码：`native-v1.21.6` 标签提交 `64fc2fa3caad6a74b5329ca8a7df850a531cdc18`。回退是在用户需要时用 1.21.6 公开签名安装器重装；不移动、不重写旧标签或 Release。回滚未在隔离环境演练。

### 公开读回与用户更新验收

- GitHub Actions：[run 53096925308](https://github.com/Ck-epsilon/aura-muran/actions/runs/53096925308)，`status=completed`、`conclusion=success`、`headSha=8006b9f086f7bea496b4b1b26b44c8f5de3d3e39`；job `windows-native-release` 15m32s 全步骤成功。日志中两种锁定测试配置均显示 `507 passed; 0 failed; 1 ignored`（05:58:35Z 与 06:00:42Z，各 508 项）；通知校验为 306 entries / 3221761 bytes / SHA-256 `b805490ee9f2e5bdffe9cafe2ce72c8929e6ddd728a15d94c4d97d742492c524`；唯一 annotation 是 actions 的 Node.js 20 弃用提示。运行日志仅保存在临时目录并在本轮收尾清理，公共证据为上述 run 链接。
- 公开状态：`gh api repos/Ck-epsilon/aura-muran/releases/tags/native-v1.21.7` → id `506183408`、`draft=false`、`prerelease=false`、`published_at=2027-01-01T06:06:36Z`、<https://github.com/Ck-epsilon/aura-muran/releases/tag/native-v1.21.7>；`gh api repos/Ck-epsilon/aura-muran/releases/latest` → `native-v1.21.7`；远端标签 `native-v1.21.7` 指向 `8006b9f086f7bea496b4b1b26b44c8f5de3d3e39`。
- 公开四项资产（下载后的实测字节/哈希与 GitHub API digest 一致）：安装器 10,590,094 B / `97278661c64e03cf148879815fdc9ace801b9e3a559d6cc4c9f26706b9d8b0c3`；`.sig` 460 B / `8fb90dea899ebd3f14f1116aff172b56d8578d9a802bf67bd6c7afa970b97567`；`.sha256` 100 B / `936f9307affe9076f75a7f8192d959eaf7796766e25276ba3ecddabbdde20cbf`；`latest-native.json` 865 B / `88d23f37615e6dcb221d86ad998013fcb73fdf6ea2b9bc77f24e333facb5efc3`。本版没有旧客户端 `latest.json`，符合四资产口径。
- 公开读回：下载到 E 盘临时目录后运行 `Test-NativeReleaseBundle.ps1 -Version 1.21.7 -Repository Ck-epsilon/aura-muran -BundleDirectory <下载目录>` 通过（三项 VALID）；独立验签器对下载的安装器输出 `VERIFIED installer=… bytes=10590094 version=1.21.7 key_id=627893B4C1AF4C8E`，退出 0；从公开更新地址 `https://github.com/Ck-epsilon/aura-muran/releases/latest/download/latest-native.json` 下载的 865 B 与资产同哈希 `88d23f37…b5efc3`，version 1.21.7、URL 指向本 tag、signature 文本与 `.sig` 逐字一致。上一版 `native-v1.21.6` 的五个资产字节与 digest 与其记录一致，标签仍指向 `64fc2fa3caad6a74b5329ca8a7df850a531cdc18`；旧标签未移动、旧 Release 未改写。
- 用户更新入口及结果：待用户通过 1.21.6 的顶部更新箭头（应用内更新）或 GitHub Release 手动安装 1.21.7 后验收；当前不写成已通过，也未代替用户在机器上安装。

### 当前状态

已发布，待用户更新验收

说明：V1 与正式构建第 1 次在同一标签推送触发，触发前已预登记；二者均成功并完成公开读回。本版已用 V 1 / 2；1.21.6 的旧账本属于上一交付版本。用户反馈更新成功前不改为「已通过」。

---

## 1.21.6 发布记录（已发布，待用户更新验收）

> 项目级固定参数见 [RELEASE_PROFILE.md](RELEASE_PROFILE.md)。本版从 0 / 2 开始；1.21.5 及更早记录保持原文。

### 交付版本

- 版本号：**1.21.6**；正式标签 `native-v1.21.6` → 提交 `64fc2fa3caad6a74b5329ca8a7df850a531cdc18`。公开 Release id `499115716`，`published_at=2026-12-27T02:59:13Z`，`draft=false`、`prerelease=false`，仓库 `/releases/latest`。
- 交付范围：Windows x64 原生版 per-user 安装器、安装器签名与校验和、`latest-native.json` 原生更新源，以及为旧客户端保留的 `latest.json` 副本，共五个公开资产。安装器随附 MITNC-1.0 `LICENSE.txt` 与完整原生第三方通知；既有标签、Release 和历史记录不重写、不移动。
- 交付给谁：GitHub `Ck-epsilon/aura-muran` 的 Windows x64 原生版用户，包括已安装 1.21.5 的用户。本版是 1.21.5 之后的原生补丁发布。
- 本版带入：应用图标嵌入 EXE；馆藏首帧异步缩略图与离屏行跳过；主聆听室字幕去黑底并移到画片下方；引力透镜在关闭 Windows 客户端动画时仍以指针快照可见；播放模式只画图标；收件台与更新图标区分；手账从当前界面、运行时、状态与文档移除；调音页增加左右声道峰值包络/12 段频谱/声像与相关度，以及 0.25 ms 近场串扰（默认 62%，可调）。这些改动在 R 提交前已完成的受影响模块定向回归与独立复核中验证；本轮只增加发布元数据。
- 依赖与通知：本版已有 `embed-resource 3.0.12` 构建依赖；重新生成的通知为 296 个条目、3,134,689 字节、SHA-256 `98c17b956b8aa5deda82f30ced79599d6bf4d290571630a4b353dc3d2057b348`；CSV 296 行、54,983 字节、SHA-256 `41890d30038740253eac33a3e119e1652b654d8a4634b4211c55493c5b621e95`。

### 起点与发布候选

- main 验证起点 R（上一轮在本会话直接提交到本地 main、随后完成受影响模块回归与独立复核的集成交付提交）：`e256b6c0a71010fd0a3bcf47bbe50b1c75677c32`。
- 发布候选提交 S（版本号、通知与发布说明等发布元数据）：`71a1ebe8ee93787e10b6b44d0ba795a676e226e3`（`Prepare native 1.21.6 release metadata`）。
- S 相对 R 只改动：`README.md`、`RELEASE_PROFILE.md`、`docs/native-third-party-components.csv`、`docs/使用与迁移.md`、`docs/原生第三方通知.md`、`docs/第三方组件.md`、`docs/许可.md`、`native/Cargo.lock`、`native/Cargo.toml`、`native/THIRD_PARTY_NOTICES.txt`、`native/packaging/windows/README.md`、`native/packaging/windows/installer.nsi`、`native/src/update/mod.rs`（仅打包版本断言）、`scripts/native-release/Get-NativeReleaseMetadata.ps1`、`scripts/native-release/README.md`。没有产品行为、依赖或构建脚本改动；通知与锁定输入已按新版本重新生成。
- 候选输入：`native/Cargo.lock` SHA-256 `b5c088f71e3a30cfc4147f6b138889fdefe9eb512bdb8a988de6198f9176e66b`；`native/THIRD_PARTY_NOTICES.txt` 3,134,689 字节，SHA-256 `98c17b956b8aa5deda82f30ced79599d6bf4d290571630a4b353dc3d2057b348`。
- 工具链：rustc 1.100.1、cargo 1.100.1；正式工作流在 GitHub Actions `windows-latest` 上以 `dtolnay/rust-toolchain@stable` 执行。

### 命令

- 全量验证（V，计次数）：推送 `native-v1.21.6` 标签触发 `.github/workflows/native-release.yml` 的 `windows-native-release` job（同一触发也是正式构建和发布，见 V 表与正式构建表）。
- 定向测试（不计 V；实际执行时记录）：在 S 上运行 `Get-NativeReleaseMetadata.ps1 -Tag native-v1.21.6` 退出 0；`New-NativeThirdPartyNotices.ps1 -Check` 输出 `THIRD-PARTY NOTICES MATCH: 296 entries, 3134689 bytes, SHA-256 98c17b956b8aa5deda82f30ced79599d6bf4d290571630a4b353dc3d2057b348`；`cargo fmt --all -- --check` 退出 0；`cargo test --locked -- version -- --test-threads=1` 与 `cargo test --locked --features native-updater -- version -- --test-threads=1` 各 12 passed。R 上已通过受影响模块 166 passed / 1 ignored（audio 21、art 13、prefs 8、identity 5、runtime 47、pages 21、app 36、gravity 13、moments 1、widgets 1）。
- 开发用（不计 V）——检查：`git diff --check`；发布元数据预检与第三方通知 `-Check`；`cargo fmt --all -- --check`。
- 开发用（不计 V）——调试构建 / 本地运行：本轮仅发布元数据变更，无新增调试构建；既有 release 可执行文件由 R 构建并可隔离预览。
- 正式构建（不计次数，每次须登记）：推送 `refs/tags/native-v1.21.6`；它触发一次 `native-release.yml`，包含锁定全量验证、发布构建、NSIS 打包、签名、五项资产草稿下载复核与发布。
- 验收：发布后下载公开五项资产，在隔离目录运行 `Test-NativeReleaseBundle.ps1 -Version 1.21.6 -Repository Ck-epsilon/aura-muran -BundleDirectory <下载目录>`，并运行独立验签器核对安装器 `.sig`、版本和公钥。
- 冒烟：发布工作流内的本地 stage 与草稿下载复验；发布后核对最新 tag、资产字节与更新清单、上一版资产未被改动。用户本人通过 1.21.5 的应用内更新入口（顶部更新箭头 → 重启更新）或手动下载安装完成验收；本机不代用户安装。

### 全量验证预算

已用次数：1 / 2（V1 在触发前登记；本轮同时计为正式构建第 1 次）

| 轮次 | 发起时间 | 源码提交 / 哈希 | 全量验证命令或 CI job | 结果 | 阻断缺陷 / 后续 |
|---|---|---|---|---|---|
| V1 | 2026-12-27 10:46:44 +08:00（10:46 预登记；workflow createdAt 02:46:52Z） | 标签提交 `64fc2fa3caad6a74b5329ca8a7df850a531cdc18`（由 S `71a1ebe` 仅追加发布记录） | `git push origin refs/tags/native-v1.21.6` → `.github/workflows/native-release.yml` / `windows-native-release`，同一次 run 的两种锁定测试配置与后续构建/签名/发布步骤合计为一次 | **通过**：run [52046393228](https://github.com/Ck-epsilon/aura-muran/actions/runs/52046393228)，completed / success，02:46:52Z–02:59:53Z；两种锁定测试配置各 467 passed / 1 ignored；所有步骤成功 | 无阻断；唯一 annotation 是 actions 的 Node.js 20 弃用提示，不影响结果 |
| V2 | 未使用 | — | — | — | — |
| V3（仅在停止报告后经用户明确同意时填） | 未使用 | — | — | — | — |

### 正式构建记录（次数不限，每次发出前先增加一行并填写输入）

| 序号 | 发起时间 | 构建命令 | 源码提交 / 哈希 | 锁文件哈希 / 工具链 | 结果 | 产物与哈希 | 验收 / 冒烟 | 阻断缺陷 / 后续 |
|---|---|---|---|---|---|---|---|---|
| 1 | 2026-12-27 10:46:44 +08:00（10:46 预登记） | `git push origin refs/tags/native-v1.21.6` | `64fc2fa3caad6a74b5329ca8a7df850a531cdc18` | `b5c088f71e3a30cfc4147f6b138889fdefe9eb512bdb8a988de6198f9176e66b` / rustc 1.100.1、cargo 1.100.1 | **成功**：workflow run 52046393228，02:46:52Z–02:59:53Z，conclusion=success | 安装器 10,516,601 B / `5175cce38e58b3219d325c61eaa3ded6db8a2975c9c2bd26214497574a5c127b`；`.sig` 444 B / `e817247f2d8fa3f49078d702f3ed005a9cee48668543c0577fefe49e89f8deee`；`.sha256` 100 B / `43e9214583aa9222e01451afbb2fea2b0c6d855765c15f3903a27cda1b8cb375`；`latest-native.json` 844 B / `310515e860dd1e83afebd3b1b67d76f00279043646f2ca8278146568ec0d8ad8`；`latest.json` 8,106 B / `e5a3e4dfc1643865d6072ad47646f662e4151c083959c8a247f6a779944df787` | `Test-NativeReleaseBundle.ps1` 逐项 VALID；独立验签器 `VERIFIED installer=… bytes=10516601 version=1.21.6 key_id=627893B4C1AF4C8E`，退出 0；公开更新源 `latest-native.json` 读回 version=1.21.6 | 无 |
| 2 | 未使用 | — | — | — | — | — | — | — |

### 回滚点

- 上一版产物：`native-v1.21.5`；安装器 `Muran-Native_1.21.5_x64-setup.exe` 10,483,746 B，SHA-256 `6dbaee1614e4c9bc0ff71755c3ddd07ef60f22abb346d16fd6e012d951f769eb`，<https://github.com/Ck-epsilon/aura-muran/releases/tag/native-v1.21.5>。
- 上一版源码：`native-v1.21.5` 标签提交 `00ae1487f9da5ac475e26db83571e42bd70d3a06`。回退是在用户需要时用 1.21.5 公开签名安装器重装；不移动、不重写旧标签或 Release。回滚未在隔离环境演练。

### 公开读回与用户更新验收

- GitHub Actions：[run 52046393228](https://github.com/Ck-epsilon/aura-muran/actions/runs/52046393228)，`status=completed`、`conclusion=success`、`headSha=64fc2fa3caad6a74b5329ca8a7df850a531cdc18`；job `windows-native-release` 12m57s 全步骤成功。日志中两种锁定测试配置均显示 `467 passed; 0 failed; 1 ignored`（02:52:29Z 与 02:54:10Z）；通知校验为 296 entries / 3134689 bytes / SHA-256 `98c17b956b8aa5deda82f30ced79599d6bf4d290571630a4b353dc3d2057b348`；日志保存在 `E:\muran-relief-work\release-1-21-6\workflow-run-52046393228.log`。
- 公开状态：`gh api repos/Ck-epsilon/aura-muran/releases/tags/native-v1.21.6` → id `499115716`、`draft=false`、`prerelease=false`、`published_at=2026-12-27T02:59:13Z`、<https://github.com/Ck-epsilon/aura-muran/releases/tag/native-v1.21.6>；`gh api repos/Ck-epsilon/aura-muran/releases/latest` → `native-v1.21.6`。
- 公开五项资产（下载后的实测字节/哈希与 GitHub API digest 一致）：安装器 10,516,601 B / `5175cce38e58b3219d325c61eaa3ded6db8a2975c9c2bd26214497574a5c127b`；`.sig` 444 B / `e817247f2d8fa3f49078d702f3ed005a9cee48668543c0577fefe49e89f8deee`；`.sha256` 100 B / `43e9214583aa9222e01451afbb2fea2b0c6d855765c15f3903a27cda1b8cb375`；`latest-native.json` 844 B / `310515e860dd1e83afebd3b1b67d76f00279043646f2ca8278146568ec0d8ad8`；`latest.json` 8,106 B / `e5a3e4dfc1643865d6072ad47646f662e4151c083959c8a247f6a779944df787`。
- 公开读回：`Test-NativeReleaseBundle.ps1 -Version 1.21.6 -Repository Ck-epsilon/aura-muran -BundleDirectory E:\muran-relief-work\release-1-21-6\public` 通过（三项 VALID）；独立验签器对下载的安装器输出 `VERIFIED installer=… bytes=10516601 version=1.21.6 key_id=627893B4C1AF4C8E`，退出 0；经 `https://github.com/Ck-epsilon/aura-muran/releases/latest/download/latest-native.json` 下载的字节 SHA-256 为 `310515e8…0d8ad8`、version 1.21.6、URL 指向本 tag、signature 与 `.sig` 字节一致；同地址 `latest.json` 仍为 `e5a3e4df…44df787`，上一版 `native-v1.21.5` 五项资产 digest 与其记录一致。
- 用户更新入口及结果：待用户通过 1.21.5 的顶部更新箭头（应用内更新）或 GitHub Release 手动安装 1.21.6 后验收；当前不写成已通过，也未代替用户在机器上安装。

### 当前状态

已发布，待用户更新验收

说明：V1 与正式构建第 1 次在同一 tag 推送触发，在触发前登记；全量验证和正式构建均成功。本版已用 V 1 / 2；1.21.5 的 2 / 2 旧账本属于上一交付版本，不用于本版。用户反馈更新成功前不改为已通过。

---

## 1.21.5（已发布：RC1 推送网络失败，RC2 成功；2/2）

### 交付版本

- 版本号：**1.21.5**；标签 `native-v1.21.5` → 提交
  `00ae1487f9da5ac475e26db83571e42bd70d3a06`。公开 Release id `498441793`，
  `publishedAt=2026-12-26T13:26:11Z`，`draft=false`、`prerelease=false`、仓库 latest。
- 交付范围：Windows x64 原生版的 per-user 安装器、安装器签名及校验和、
  `latest-native.json` 原生更新源、为旧客户端保留的 `latest.json` 副本，共五个资产；
  安装器随附 MITNC-1.0 `LICENSE.txt` 与完整原生第三方通知。既有 `native-v1.21.4`
  及更早的 Release、标签、资产不重写、不移动。
- 交付给谁：GitHub `Ck-epsilon/aura-muran` 的 Windows x64 原生版用户，包括已安装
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
  -Repository Ck-epsilon/aura-muran -BundleDirectory <下载目录>` 及独立验签器；从公开
  资产下载后用安装器更新当前实际入口，再实际启动确认画片为 16:10、旧失败告警清除。
  结果在发布后追记于此；正式发布资产哈希以工作流和验收记录为准。
- 回滚点：上一版 Release `native-v1.21.4`，标签提交
  `647fe84736910aaaae55f18c2cf583bd8b761675`；安装器原始 SHA-256
  `5f5bec1204950eab78c01b0274f02f2defe19df0f22035b9d012f1688abcc6f0`。

### 正式发布结果与当前实际入口

- 成功工作流 run
  [51952731018](https://github.com/Ck-epsilon/aura-muran/actions/runs/51952731018)：
  `headSha=00ae1487f9da5ac475e26db83571e42bd70d3a06`，`createdAt=2026-12-26T13:13:14Z`，
  `updatedAt=2026-12-26T13:26:58Z`，`status=completed`、`conclusion=success`；
  build/sign/draft-download-recheck/publish/latest 全步骤成功。公开 Release：
  <https://github.com/Ck-epsilon/aura-muran/releases/tag/native-v1.21.5>（五个资产）：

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
- 2026-12-26 正式发布：[幕间原生版 1.21.4](https://github.com/Ck-epsilon/aura-muran/releases/tag/native-v1.21.4)
  （Release id `498092875`，`draft=false`、`prerelease=false`，发布 API 时间
  `2026-12-26T05:52:57Z`）。仓库 `releases/latest` 也指向该标签，恰有五个资产。
- 交付范围：Windows x64 原生版的 per-user 安装器、安装器签名及校验和、`latest-native.json`
  原生更新源，以及为旧客户端保留的 `latest.json` 副本；安装器随附 adopted MITNC-1.0
  `LICENSE.txt` 与完整原生第三方通知。既有 `native-v1.21.3` 及更早的发布、标签和历史包
  不重写、不补发。
- 交付给谁：GitHub `Ck-epsilon/aura-muran` 的 Windows x64 原生版用户，包括从已安装原生版走
  签名自动更新通道的用户。该版本使用新的版本号，没有复用旧的 `native-v1.21.3` 标签。

## 正式发布结果

- [Native Release run 51904064919](https://github.com/Ck-epsilon/aura-muran/actions/runs/51904064919)：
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
- `Test-NativeReleaseBundle.ps1 -Version 1.21.4 -Repository Ck-epsilon/aura-muran -BundleDirectory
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
  `https://github.com/Ck-epsilon/aura-muran.git`，触发一次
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
  `scripts/native-release/Test-NativeReleaseBundle.ps1 -Version 1.21.4 -Repository Ck-epsilon/aura-muran -BundleDirectory <下载目录>`，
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
  `https://github.com/Ck-epsilon/aura-muran/releases/tag/native-v1.21.3`。
- 上一版源码：标签 `native-v1.21.3`，提交 `e436b0665c89c90e18936ab397189c1b6163e872`；
  旧发布仓库另保留在同仓标签中，不在本轮移动或删除。

## RC 计数

已用轮次：2 / 2（RC1 失败；RC2 成功）。没有第 3 轮。

| 轮次 | 开始时间 | 构建命令 | 源码哈希 | 结果 | 产物与哈希 | 阻断缺陷 |
|---|---|---|---|---|---|---|
| RC1 | 2026-12-26 13:22:52 +08:00 发出；工作流 05:22:58Z 创建，05:23:54Z 结束 | `git push origin refs/tags/native-v1.21.4` | `3059c0921d806502f0504215fb7bbb2d199feaa6` | 失败：run [51902466117](https://github.com/Ck-epsilon/aura-muran/actions/runs/51902466117)，第 7 步元数据预检 | 未生成产物；第 8–18 步全部 skipped，无 Release | Windows 检出 `core.autocrlf=true` 把 LF 的 LICENSE/通知等改成 CRLF。第 7 步期望 `b85ff5ed…90be6c`，实际得到 `6db9f8c3…301b28`；未开始编译或签名。 |
| RC2 | 2026-12-26 13:38 +08:00 发出；run 05:38:26Z 开始，05:53:53Z 成功 | `git push --force-with-lease=refs/tags/native-v1.21.4:3059c0921d806502f0504215fb7bbb2d199feaa6 origin refs/tags/native-v1.21.4`（仅用一次） | 标签最终指向 `647fe84736910aaaae55f18c2cf583bd8b761675`；字节输入来自 `4f51f8fa2e012160079ee707464f451636ecb2d0` | **成功**：run [51904064919](https://github.com/Ck-epsilon/aura-muran/actions/runs/51904064919)，发布于 05:52:57Z | 五个公开资产，安装器 10,481,946 字节，SHA-256 `5f5bec…bcc6f0`；完整表见上 | 无。修复 `.gitattributes`/LF 字节输入与预登记文档；独立只读复核确认无遗留阻断。 |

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

本次由正式安装器完成真实切换，不是应用内自动迁移；正式更新器的篡改、错签、旧清单
重放等在线负例仍未验证。详证和封存清单见
`native-repair-evidence/r26/final-cutover-r29/report.md` 与该目录的 `manifest.sha256`
（888 行，SHA-256 `dcebd7f7747f4e4714cd5476ec80067bd81afd16093e7e799afc3e2a073af2ce`）。
