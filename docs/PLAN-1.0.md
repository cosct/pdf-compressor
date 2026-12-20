# 1.0 原生桌面迁移与交付验收计划

更新：2026-12-20。当前范围是唯一 GPUI 桌面端、独立原生打包与既有 core/CLI/Android 的兼容维护。
详细自动测试计数与实测记录统一维护在 [TESTING.md](TESTING.md)，性能基准与实测对比统一维护在 [BENCHMARK.md](BENCHMARK.md)，避免多文档重复记账造成漂移。

## 1. 当前范围与非目标

- 唯一桌面实现是 `crates/pdf-compressor-gui`；旧 Vue/Tauri 产品、浏览器预览、`spike.rs` 原型及无消费者的 `pdf-core/specta` 特性均已移除。
- 使用官方 GPUI 0.3.0 与 kit/component/base 1.0.0 同一类型体系；四个 workspace 成员各自声明 MSRV（`pdf-core` 1.88、`xtask` 1.88、`pdf-core-ffi` 1.93、`pdf-compressor-gui` 1.100），开发与 CI 主腿使用 Rust 1.100.1。
- 保留原 CLI 子命令/参数/退出码/流纪律、core 预设事实源、preset/quick 配置及迁移链；GUI 直接复用 core。
- 原生队列使用自己的 `gui-state.json`；**不自动迁移旧 WebView 队列**。密码不持久化；`gui-state.json`、`preset-user-config.json`、`quick-profile.json` 损坏或加载失败均受写保护，禁止普通保存静默覆盖。
- 原图与现有 native visual 证据保留；真实 GPU/font smoke 与 306 张 Capture PNG/JSON 已验证，完整跨平台视觉等价与实机交互仍须独立验收。
- 不新增编解码器、硬进程内存预算或立即取消承诺；不触碰真实用户配置、不下载/执行更新、不自动修改远程 tag/release。

## 2. 工程与交付约定

版本唯一人工源是根 `package.json.version = 1.0.0`；Node 仅运行 `scripts/sync-version.mjs` 的同步与只读检查（`--tag` 必须为 `vVERSION`），没有 npm 依赖或前端构建。
同步覆盖七个目标：GUI/core/FFI/xtask 四个 Cargo manifest、根 `Cargo.lock`、独立 `crates/pdf-core/fuzz/Cargo.lock` 中的本地 core 版本，以及 Android `versionName`。

`xtask` 提供 `build/stage/bundle/package/verify/finalize/paths`（`--target TRIPLE --format all|deb|appimage|nsis|dmg|app-tar`）。CI 显式设置 `CARGO_TARGET_DIR`，本地解析 Cargo metadata，产物输出至 `<target_directory>/xtask/{stage,dist}`。

| 产物 | 固定 1.0 资产名与布局 |
| --- | --- |
| Deb / AppImage | `PDF.Compressor_1.0.0_amd64.deb` / `PDF.Compressor_1.0.0_amd64.AppImage`，GUI/CLI 在 `/usr/bin`；AppImage 仅带用户态依赖（不打入宿主 EGL/Vulkan/Wayland client） |
| Windows | `PDF.Compressor_1.0.0_x64-setup.exe`；GPUI 仍装 `app.exe`，CLI 装 `binaries\pdf-compressor-cli.exe` |
| macOS | `PDF.Compressor_1.0.0_universal.dmg`；另有内部单一 `PDF Compressor.app/` 根的 `PDF.Compressor.app.tar.gz` |
| Arch | `pdf-compressor_1.0.0_amd64.pkg.tar.zst`；含 `provides`/`conflicts`、32/128/256 图标、完整法律文本与 Nautilus 安装器 |

Windows 使用自有 `installer.nsi`、右键宏与 PowerShell 5.1 安全 helper（`VERSION`/`PAYLOAD_DIR`/`OUTPUT_FILE`/`ICON_FILE` 四 define）；兼容 `/P`（passive）、`/S`、`/UPDATE`、`/R`、`/ARGS` 及可选 `/PID=<decimal>`（同一句柄核对真实安装路径，禁止镜像名扫杀），安装前有界等待旧进程释放文件锁，卸载先删载荷再清注册表/快捷方式，不删除用户配置或输出。

## 3. 发布门槛

> 自动回归计数、MSRV 实测、SDK 签名/归档校验与本机包产物状态以 [TESTING.md](TESTING.md) 为准；性能对比以 [BENCHMARK.md](BENCHMARK.md) 为准。

- [x] 官方 GPUI 0.3.0 / kit 1.0.0 与 Rust 1.100.1 下默认及 `jpx,cmyk-cms` 双配置 workspace 回归、严格 clippy、格式、版本与工作流 YAML 校验全部通过。
- [x] 四个 workspace 成员 MSRV 分别验证（`pdf-core` 1.88、`xtask` 1.88、`pdf-core-ffi` 1.93、`pdf-compressor-gui` 1.100）。
- [x] 真实 GPU/font smoke 与 306 张生产 Capture PNG/JSON（含两页 sRGB 对照）验证通过。
- [x] 核心引擎与 GPUI 性能优化落地并通过同机同语料 `scripts/bench/run.py --check`（零回归项；`target-size 2MB` 耗时 -41.8%、峰值 RSS -34.8%）。
- [x] 本机 release GUI/CLI 构建、真实进程 `--version`/`--help` 与 5 类 IPC 烟测、AppImage（7-Zip/ELF/AppRun/`--cli --help`）与 Arch（19 路径/`provides`/`conflicts`）验证通过（产物为 unsigned）。
- [x] 官方 `minisign 0.12` 与 `7-Zip` 真实 SDK 测试通过（临时测试密钥，未读取生产私钥）。
- [ ] 官方旧 Linux baseline（Ubuntu 22.04）重建/运行、`.deb` 载荷、选档/压缩/打开/右键及原位升级烟测完成（本机 ELF GLIBC floor 2.44 不代表 Ubuntu 22.04 通用兼容）。
- [ ] Windows 真实 `makensis`/PowerShell 5.1 实机验收：编译、新装、非 ASCII 用户名路径升级、`/P /S /UPDATE /R /ARGS /PID=`、卸载保留配置与输出。
- [ ] macOS universal 双架构、`.dmg` 与 `PDF.Compressor.app.tar.gz`、真实 `plutil`/Finder Quick Action 及启动/文件关联/取消实机验收。
- [ ] 旧版本客户端使用既有公钥对 1.0 新产物真实验签与原位升级验证。
- [ ] Android 本候选 APK 签名、双 ABI、API 34+ 前台服务、arm64 真机低内存与 Doze 后台恢复实机验收。
- [ ] OS 签名/公证状态与 SmartScreen/Gatekeeper 流程核实；当前无 Authenticode / Developer ID / 公证。
- [ ] 候选版本观察期从实际发布候选源码重新计时，至少两周无阻塞回归。

## 4. 发布与更新边界

- `release.yml` 的 `workflow_dispatch` 默认仅产出 workflow artifacts；仅显式 `upload_to_draft=true`（或 tag push）进入签名/草稿分支，且强制验证远端 tag commit 等于构建源码、并发按 tag 串行化、拒绝覆盖 public release。
- `xtask finalize` 在六类桌面资产齐全后用固定 SHA 的 `minisign 0.12` 签名并独立验签，生成 `latest.json`、四类 updater `.sig`（outer-base64）与签名 `SHA256SUMS`。保留既有公钥及历史 secret 名称 `TAURI_SIGNING_PRIVATE_KEY` / `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 仅用于维护既有信任链。
- Arch 不生成 `.pkg.tar.zst.sig`（避免 pacman 误认 OpenPGP）；Android APK 签名与校验和独立于桌面 `SHA256SUMS`。
- GPUI 应用内更新仅手动检查和打开固定 Releases 页，不下载、验签、安装或重启。

## 5. 历史记录摘要（R01–R15 与 Android 起步，2026-10 至 2026-11）

早期可靠性收口（R01–R15）与 Android P0–P6 落地成果保留于共享 `pdf-core` / `pdf-core-ffi` / `android/`：
- **文件安全（R01/R13/R14）**：`pdf-core::atomic_file` 独占临时文件与原子替换（现含流式 `write_stream_checked`），提交前复查取消，失败保留旧目标，预设写串行化。
- **内存与并发（R07）**：有界工作线程池、逐图缓存裁剪与全局预算联动、Android 串行图片处理与受控缓存预算。
- **Android（R02–R06/R08–R10）**：`dataSync` 前台服务权限、SAF IO 线程限量读取与失败清理、分析密码重试与 generation 隔离、WorkManager 顺序链、分 variant 双 ABI 构建校验。
- 2026-11-16 历史提交曾将版本单源升至 1.0.0（Android `versionCode` 1→2）并产出旧 Tauri 草稿；该草稿与本分支 GPUI 源码不对应，正式切换须在完成上方未勾选门槛后经人工显式确认执行。
