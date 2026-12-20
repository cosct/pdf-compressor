# 测试指南

1.0 桌面端只有 GPUI。旧 Tauri/Vue/TypeScript bindings 与参考预览已退役，不能再运行旧前端质量门或用旧截图证明新依赖已通过。
架构与打包见 [开发指南](DEVELOPMENT.md)，当前发布门槛见 [1.0 计划](PLAN-1.0.md)。

## 1. 测试层次与完整质量门

| 层 | 命令 | 验证内容 |
| --- | --- | --- |
| 版本与仓库脚本 | `node --test scripts/sync-version.test.mjs` | 单源版本、GUI/工具/lock/Android 漂移、只读检查、写前完整预检 |
| 下载构建工具 | `python3 -I scripts/test_native_tools.py` | 固定 SHA、HTTPS、私有目录、拒绝覆盖/链接/路径逃逸/重复归档项；不执行假工具 |
| 引擎与 CLI | `cargo test --locked -p pdf-core` | 原子写入、取消、解码/编码、目标搜索、质量/保真、真实 CLI 进程契约 |
| FFI | `cargo test --locked -p pdf-core-ffi` | DTO、错误映射、输入预检、进度/取消、预设与 Kotlin 译文闭集 |
| GPUI 功能 | `cargo test --locked -p pdf-compressor-gui` | 队列、设置、quick、通知/密码/菜单、真实输入分发、原生启动与持久化 |
| 原生发布工具 | `cargo test --locked -p xtask` | 构建记录、布局、目标映射、归档、覆盖安全、签名和缺资产失败 |
| 真实渲染 | 显式 ignored smoke/capture | 真实平台字体、glyph bitmap、native renderer、生产 AppView PNG |
| 平台发行 | xtask + 原生 OS 工具/隔离机器 | 真安装包载荷、安装/卸载、原位升级、GUI/CLI/右键、OS 签名 |
| Android | Gradle + bindings/APK 检查 | 既有原生 Kotlin 路线；实机门槛独立 |

GUI 使用 Rust **1.100+**。GPUI 0.3.0 的宏使用 `str::trim_prefix`，在 1.100.0 才稳定；旧默认 1.99 不能替代此编译器。
本轮使用工作区隔离的 1.100.1，不更改系统默认工具链，不使用 nightly/RUSTC_BOOTSTRAP 绕过稳定性。

```bash
node scripts/sync-version.mjs --check
bash scripts/quality-gate.sh

# 根 default-members 是 GUI；完整检查必须显式 --workspace
cargo test --locked --workspace
cargo test --locked --workspace --features jpx,cmyk-cms
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --features jpx,cmyk-cms -- -D warnings
cargo fmt --all -- --check
git diff --check
```

质量门不再包含已移除的 `pdf-core/specta` 特性和旧桌面绑定生成链。
`pdftoppm` 是完整保真质量门的前置条件。三平台构建、四 crate 独立 MSRV（`pdf-core` 1.88、`xtask` 1.88、`pdf-core-ffi` 1.93、`pdf-compressor-gui` 1.100）、fuzz、audit 和真实视觉分别记录，不把其中一层替代另一层。

## 2. 原生功能与安全回归

### 保留的功能

- 队列与分析/压缩调度、取消 ACK 和任务结束分离、选中文件/全队列指标。
- 逐文件参数、预设身份、目标大小与单位、滑块/数值真实 Enter/Blur、锁定保护。
- quick profile 独立 draft、原子写入、损坏配置保护、空覆盖重置、保存后 CLI 同语义。
- 中/英与 System 偏好、结构化 notices、已有通知随语言刷新、未知码 fallback。
- 全局 toast、密码尝试 tuple、两项结果菜单、输出白名单及原生 picker/drop。
- 更新单次手动检查、20 秒/1 MiB/5 次安全重定向、ring/平台证书、会话缓存和固定 releases 页。

### 1.0 原生入口新增检查

- `--version`/`--help` 在 display/font/renderer 前退出；版本带 GPUI 标识。
- 空参数唤起、相对路径按发送端 cwd 绝对化、单实例 acquisition 竞态、有限消息/队列/等待与关联 ACK。
- Unix 私有 endpoint/peer owner、Windows SID/DACL 与独占 pipe；写入 socket 不等于已入队。
- macOS file URL/reopen/取消最小化；末窗口退出，不留下只持失效弱视图的进程。
- restore 完成前外部输入缓冲、退出 flush、串行保存与未来/损坏状态禁止默认覆盖。
- `System` 主题变化只改变有效外观，不把 System 偏好改写成固定主题。

测试使用临时 state/preset/quick 路径；None/Some 的测试状态路径均不读写真实用户配置。
共享预设与 quick 路径继承已有 core 迁移。旧 WebView localStorage 队列没有自动迁移桥；不能把 GPUI 自身旧数组兼容说成跨壳迁移完成。

## 3. 真实字体与生产视图截图

必须区分：

1. `TestAppContext`：真实鼠标/键盘分发与状态/几何，但使用测试字体，**不证明像素**。
2. `HeadlessAppContext::with_platform`：真实 text system、完整 AllAssets、native renderer 与 PNG；缺字体或 renderer 是失败，不成功跳过。
3. 视觉基准对照：保留的原截图/历史参考 PNG，按同 CSS 画幅及共同 sRGB 比较。原 Vue 运行预览已经删除，不能再声称本轮有实时 Vue 走查。

新版 `open_window` 返回 Task；测试在释放 `cx.update` 借用后，用**前台**执行器 `block_test` 推进同 session 任务。
测试窗口正常 activate 后才验证 Focus/Blur，控制键发 KeyDown/KeyUp，不用模拟 IME 换行冒充 Enter。

```bash
# 每次选择全新的目录，不覆盖任何原有证据
PDF_COMPRESSOR_SMOKE_DIR="$PWD/target/gui-headless/gpui-1.0-smoke" \
  env -u DISPLAY -u WAYLAND_DISPLAY cargo test --locked -p pdf-compressor-gui \
  test_support::tests::native_headless_screenshot_smoke \
  -- --exact --ignored --nocapture --test-threads=1

PDF_COMPRESSOR_VISUAL_OUT="$PWD/target/gui-headless/gpui-1.0" \
  cargo test --locked -p pdf-compressor-gui --features jpx,cmyk-cms \
  app::view::visual::capture_ -- --ignored --nocapture --test-threads=1

# 过滤只作用于页面/状态矩阵；用 exact 选择对应组，零匹配失败
PDF_COMPRESSOR_VISUAL_OUT="$PWD/target/gui-headless/gpui-1.0-target" \
PDF_COMPRESSOR_VISUAL_SCENES=target,invalid-settings,unit-menu \
PDF_COMPRESSOR_VISUAL_SIZE=1200x800 \
PDF_COMPRESSOR_VISUAL_THEME=dark PDF_COMPRESSOR_VISUAL_LOCALE=zh-CN \
  cargo test --locked -p pdf-compressor-gui --features jpx,cmyk-cms \
  app::view::visual::capture_seeded_states \
  -- --exact --ignored --nocapture --test-threads=1

python3 -I scripts/compare-gpui-visual.py \
  --reference /absolute/reference.png --native /absolute/native-dpr2.png \
  --native-dpr 2 --output-dir "$PWD/target/gui-headless/comparison-new"
```

常规矩阵 48 张基础页面 + 240 张状态，`interaction-details/` 另 10 张；默认编解码能力的设置页单独导出。
本轮新版本已实际验证 **298 张**常用编解码截图和 **8 张**默认构建设置页（1200×800，中/英、暗/浅、native/能力禁用 fixture），共 **306 张 PNG/JSON**。
输出分别为 `target/gui-headless/gpui-1.0/` 和 `gpui-1.0-default/`；每张的新版本标记、PNG 尺寸、真实字形栅格与非空控件 bounds 已逐文件检查。 每张 PNG 的 sidecar 记录实际 DPR、字体解析/字形栅格、控件 bounds、fixture 和真实输入动作。
保存中冻结状态明确标记，不声称截图过程中又执行了引擎/写盘；真实存储另用功能测试。

参考图可能带 ICC/gamma，先用 Pillow/LCMS 转成共同 sRGB，再裁剪/叠图/差异图。不生成整图“完成分数”。
原 1440×900 目标主卡是左 `(20,57,964,823)`、右 `(1000,57,420,823)`；几何符合不等于全部视觉等价。
动态 backdrop-filter、抗锯齿/基线、UA bevel/tooltip 和累计亚像素仍须逐区记录；原生更新正文改为手动升级是有意能力说明，不迎合旧错误安装文案。

### 历史证据，不复用为新版通过

升级前 GPUI-pre 0.3.12 / kit-component 0.10 在 2026-12-18 验证两组各 174 项、302 张真实 PNG；旧 Vue 81 项与隔离参考 92 项也曾通过。
旧目录 `target/gui-headless/fidelity-final/`、`fidelity-default/` 及参考图保留，但**不证明 GPUI 0.3.0 / kit 1.0.0**。
旧锁定提示约 107px 对 109.6px、队列起点约差 2.2px，属于历史局部差异，升级后须重新测量。

## 4. 独立打包与签名

```bash
cargo run --locked -p xtask -- paths --target x86_64-unknown-linux-gnu
cargo run --locked -p xtask -- package --target x86_64-unknown-linux-gnu --format all
cargo run --locked -p xtask -- verify --target x86_64-unknown-linux-gnu --format all

# 官方 SDK 签名测试只生成临时测试 key，不读取生产 secret
MINISIGN=/absolute/pinned/minisign cargo test --locked -p xtask \
  official_minisign_signs_test_bytes_and_independent_verifier_rejects_tampering \
  -- --ignored --nocapture
```

- 本地工具从 Cargo metadata 取实际 target；CI 显式设置 CARGO_TARGET_DIR。GUI/CLI 均有新构建记录，不回退旧 `target/release/app`。
- 载荷检查实际 ELF/PE/Mach-O、CLI 位置、法律文本、desktop/右键资源；真安装包必须经各平台工具生成，不用 touch 文件或只检查名字。
- Windows 安装主文件是由 GPUI 二进制改安装名的 `app.exe`，不是保留 Tauri；CLI 保持 binaries 路径。NSIS 需实测旧参数和唯一卸载记录，不能按泛用 app.exe 杀进程。
- macOS GUI/CLI 均须双架构，归档只有一个 `.app` 根；旧客户端消费 `.app.tar.gz`，不能给 dmg 替代。
- 缺原生工具/旧安装基线/签名凭据是明确未验收，不以 Linux 静态检查代替 Windows/macOS。
- 四类 updater 载荷保持完整 Minisign 文本 outer-base64；生产公钥继承，错误 key、篡改、缺资产/签名都必须失败。Arch 不生成冒充 pacman OpenPGP 的 `.pkg.tar.zst.sig`。
- Native GPUI 仅检查元数据、打开固定发布页，signature 非空不是验签或安装能力。
- 官方构建工具固定版本/SHA，下载进私有隔离目录；不修改系统工具。Minisign 0.12 用于旧协议兼容，不默认切新签名格式。
- 单一收尾任务在所有资产完成后生成 manifest/签名/checksums；显式上传须 tag/source 一致且 Release 是 draft。此任务不会自动公开发布或提前更新 AUR。

## 5. 当前实施验证记录（2026-12-20）

- **仓库脚本与集成**：版本脚本 **11 项**（含独立 fuzz 锁与规范 `vVERSION` tag）、下载工具安全 **13 项**（含 `x86_64`/ELF 架构检查、每跳重定向与父级 symlink）、Nautilus/Nemo 安装及未设置环境变量回归全部通过。
- **独立发布工具 `xtask`**：**43 项通过、2 项 SDK opt-in**；官方 `minisign 0.12` 与 `7-Zip` 真实 SDK 测试分别 **1 项通过**（使用临时测试密钥，不读取生产私钥）。
- **完整双配置回归（Rust 1.100.1）**：
  - 默认 workspace：**543 项通过**，0 失败（GPUI **231** + 4 opt-in、`pdf-core` **218+19+13**、`pdf-core-ffi` **19**、`xtask` **43** + 2 opt-in）；
  - `jpx,cmyk-cms` workspace：**571 项通过**，0 失败（GPUI **231** + 4 opt-in、`pdf-core` **246+19+13**、`pdf-core-ffi` **19**、`xtask` **43** + 2 opt-in）；
  - 两轮完整 workspace 严格 `clippy --all-targets -- -D warnings`、独立 `pdf-core-ffi`、全部 6 份 workflow YAML 校验、`cargo fmt --check` 与 `git diff --check` 全部通过。
  - MSRV 实测：`pdf-core` 与 `xtask` 在 Rust **1.88** 通过，`pdf-core-ffi` 在 Rust **1.93** 通过，`pdf-compressor-gui` 声明 **1.100**（实测 1.100.1）。
- **真实字体/GPU 渲染**：复核与性能优化后重新通过 `native_headless_screenshot_smoke`（`target/gui-headless/gpui-1.0-perf-smoke/native-smoke.png`，960×480、DPR 2、Arial，含拉丁/CJK 字形栅格、SVG 与色块验证）；生产矩阵 306 张 PNG/JSON（298 常用 + 8 默认）及两页 sRGB 对比位于 `target/gui-headless/gpui-1.0*`。
- **性能基准实测**：同机同语料运行 `scripts/bench/run.py --check` 退出码 **0（零回归）**，详见 [BENCHMARK.md](BENCHMARK.md)（`target-size 2MB` 耗时 -41.8%、峰值 RSS -34.8%，常规夹具全线 -13%～-34% 且输出逐字节一致）。
- **本机 Linux 产物与边界**：`xtask package --target x86_64-unknown-linux-gnu --format appimage --force` 与 `scripts/build-arch-bundle.sh` 均已用最新优化后代码重建验证：AppImage（21.9 MB）仅带用户态依赖（不打入宿主 `libEGL`/`libvulkan`/`libwayland-client`），通过 7-Zip/SquashFS/ELF/AppRun 及 `--version`/`--cli --help` 验证；Arch zst（19.7 MB）含 `provides`/`conflicts`、32/128/256 三档图标与 19 项必需路径。两者均为 **unsigned**，本机 ELF GLIBC 下限 **2.44**，不代表 Ubuntu 22.04 通用兼容；Windows/macOS/deb 实机、旧版原位升级、OS 签名、Android 真机与观察期仍为独立发布门槛（见 [PLAN-1.0.md](PLAN-1.0.md)）。

## 6. 引擎保真、基准与对抗性输入

### PSNR

`preset_quality_is_monotonic_and_above_floors` 用 1200×900 噪声 fixture 校验预设下限与单调性：

| 预设 | 下限 | 历史校准值 |
| --- | --- | --- |
| conservative | ≥25.5 dB | ≈27.4 dB |
| balanced | ≥23.0 dB | ≈24.7 dB |
| maximum | ≥20.5 dB | ≈22.5 dB |

真实语料 opt-in：`PDF_COMPRESSOR_QUALITY_CORPUS=/path/to/corpus cargo test --locked -p pdf-core --lib real_corpus`。
首次记录质量/体积 baseline，后续体积比增长 >5% 或 PSNR 下降 >1dB 失败；没设语料不是完成真实语料验收。
性能/RSS/取消时延方法与基线见 [BENCHMARK.md](BENCHMARK.md)，`scripts/bench.sh --check` 按 10% 相对回归触发复核。
缓存预算不等于进程 RSS 上限，也不承诺取消 ACK 时任务已终止。

### Fuzz 与变异

```bash
cd crates/pdf-core
cargo +nightly fuzz run pipeline -- -max_total_time=45 -rss_limit_mb=2560
cargo +nightly fuzz run jpx -- -max_total_time=45 -rss_limit_mb=2560
cargo +nightly fuzz run bytes -- -max_total_time=45 -rss_limit_mb=2560
cargo mutants
```

fuzz 单独 workspace/lock；JPX target 必须进入真实 C 解码，不用无效随机 PDF 表面跑过。
崩溃应还原最小用例并加回归。变异按需/diff 运行，不把长期未运行工具写为通过。

### Fixture 与新测试

- 共享 `pdf-core/src/testutil.rs`，不重复确定性生成器。
- `pdf-core/assets/preset-defaults.json` 是原旧前端 JSON 的逐字节迁移，保留原断言。
- CCITT 的参数必须与编码器对应；JPX、JBIG2、CFF、ICC 有既有再生脚本和保真钉子。
- 加密测试密码只在会话/临时文件，不能进持久化或日志。
- 每个改写类测试至少断言合法 PDF、文本保留及失败/取消边界。
- 新用户文案同时进入两份 GPUI YAML，保持 key/插值闭集，不能从英文反推结构字段。

## 7. Android 与最终发布

```bash
cargo test --locked -p pdf-core-ffi
scripts/gen-android-bindings.sh --check
cd android && ./gradlew testDebugUnitTest assembleDebug lintDebug --no-daemon
```

APK 用 `scripts/check-android-apk.py` 检查双 ABI 与权限；Release CI 的 APK 未签名，正式签名独立。
安装、SAF/权限撤销、后台恢复和低内存需 API34+/arm64 真机；历史 API33/x86 模拟器通过不替代这些。
发布前还须：版本/CHANGELOG、完整新依赖质量门、真实渲染、最终载荷、原位升级验签、观察期，以及实际公开后 AUR URL/SHA。
不自动重打现有 v1.0.0、推送、覆盖草稿或公开发布；源码与 tag 不一致时收尾必须失败。
