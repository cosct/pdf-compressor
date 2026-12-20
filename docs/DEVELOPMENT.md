# 开发指南 / Development Guide

本文描述 1.0 的原生桌面工程与交付约定；当前范围和门槛见 [开发与验收计划](PLAN-1.0.md)，
用户功能见 [用户指南](USER-GUIDE.zh-CN.md)，测试体系与最新验证记录见 [测试指南](TESTING.md)，
性能基线与实测数据见 [性能基准](BENCHMARK.md)，版本历史见 [更新日志](../CHANGELOG.md)。

> 1.0 只有一个桌面实现：`crates/pdf-compressor-gui`。旧 Vue/Tauri 产品与浏览器预览已退役。
> CLI、共享预设/quick 配置和 Android 引擎入口继续保留。最新验证计数统一维护在
> [TESTING.md](TESTING.md)，避免多文档重复记账造成漂移。

## 1. 环境与依赖

| 依赖 | 约定 |
| --- | --- |
| Rust 工具链 | 按 crate 独立声明 MSRV（CI 强制校验）：`pdf-core` **1.88**、`xtask` **1.88**、`pdf-core-ffi` **1.93**、`pdf-compressor-gui` **1.100**；日常完整开发与 CI 主腿使用 **1.100.1** |
| 原生 UI | 官方 `gpui = 0.3.0`、`gpui_platform = 0.3.0`；kit/component 及其 base 使用 1.0.0 同一类型体系，版本由 Cargo.lock 锁定 |
| C/C++ 与 CMake | core 默认启用 zlib-ng，其 `libz-ng-sys` 必须使用 CMake；可选 OpenJPEG/lcms2 随 release 静态构建，不能称默认构建完全无 C 依赖 |
| Linux | pkg-config、xcb、xkbcommon/xkbcommon-x11、Wayland、fontconfig、FreeType、EGL/Vulkan 与合适的 GPU 驱动；文件选择使用 desktop portal |
| Windows | MSVC、Windows SDK（包含 `fxc.exe`）；安装包另需 NSIS/makensis、7-Zip，安全安装 helper 使用 Windows PowerShell 5.1 |
| macOS | Xcode 命令行工具；universal 包需要 x86_64/aarch64 两个 Rust target、lipo、hdiutil、codesign；Quick Action 使用系统 plutil |
| Node.js | 仅运行版本同步/检查脚本，`package.json.version` 是人工版本单源；没有 npm 依赖、前端 install/build/test 步骤 |
| Python/包工具 | 原生工具校验脚本、图像比较及 Arch makepkg 管线按需使用；Deb/AppImage/NSIS/DMG 各有独立工具要求 |
| 可选测试工具 | cargo-fuzz（nightly）、cargo-mutants、poppler 等，详见 TESTING.md |
| Android | JDK 17、Android SDK/NDK、cargo-ndk；与原生桌面壳分离，继续通过 UniFFI 共用 core |

kit 中兼容命名的 `gpui-pre` feature 在 1.0.0 选择的是官方 GPUI 0.3.0；它不代表
恢复 snapshot 包或另一个桌面后端。不要混用不同 GPUI 类型体系或为解决编译错误偷换旧库。

Linux 的发布构建依赖列表以 CI 和实际 ELF 为准。源码明确有字体、Wayland、GLES/Vulkan
动态加载路径，不能只看 `DT_NEEDED` 漏掉运行库；也不再把 WebKit/GTK webview 当 GUI 必需依赖。
缺少某平台工具只能报告该平台未验证，不能用其他平台打包成功代替。

## 2. 常用命令

以下是开发/校验入口，不表示本轮均已执行成功。先准备相应工具链和平台依赖。

```bash
node scripts/sync-version.mjs --check --tag v1.0.0  # 只检查，不改 tag/文件
node scripts/sync-version.mjs                     # 仅在有意修改 package.json.version 后同步

cargo +1.100.1 run --locked -p pdf-compressor-gui --features jpx,cmyk-cms
cargo +1.100.1 test --locked -p pdf-compressor-gui
cargo +1.100.1 test --locked --workspace
cargo +1.100.1 clippy --locked --workspace --all-targets -- -D warnings
cargo +1.100.1 bench --locked -p pdf-core
bash scripts/quality-gate.sh

cargo run --locked -p pdf-core --bin pdf-compressor-cli -- analyze <file.pdf>
cargo run --locked -p pdf-core --bin pdf-compressor-cli -- compress <file.pdf> --preset maximum
cargo run --locked -p pdf-core --bin pdf-compressor-cli -- compress <file.pdf> --target-size 5MB
cargo run --locked -p pdf-core --bin pdf-compressor-cli -- compress - --stdout < in.pdf > out.pdf
cargo run --locked -p pdf-core --bin pdf-compressor-cli -- quick <file.pdf> --grayscale
cargo run --locked -p pdf-core --bin pdf-compressor-cli -- quick <dir>/ --no-notify

cargo test --locked -p pdf-core-ffi
scripts/gen-android-bindings.sh --check
scripts/build-android-libs.sh --release
(cd android && ./gradlew testDebugUnitTest assembleDebug lintDebug --no-daemon)
```

版本脚本覆盖七个目标：GUI/core/FFI/xtask 四个 Cargo manifest、根 `Cargo.lock`、
独立 `crates/pdf-core/fuzz/Cargo.lock` 中的本地 core 版本，以及 Android `versionName`。
`--tag` 必须使用 `vVERSION`，并与人工版本单源一致；它只校验名称，不修改 Git tag。
主 workspace 只使用根 `Cargo.lock`；fuzz 是独立 workspace，保留自己的锁文件并独立校验锁图。
不要手工新增根 `[package]` 或另一份主 workspace 锁。Android `versionCode` 的递增仍需独立发布检查。

## 3. 架构与数据边界

```text
crates/pdf-compressor-gui (GPUI) ─┐
pdf-compressor-cli ──────────────┼─> crates/pdf-core
bench / fuzz ───────────────────┘          │
                                  crates/pdf-core-ffi (UniFFI)
                                           │
                                      android/ (Kotlin/Compose)
xtask/：构建记录 → staging → 原生包 → 载荷验证 → 显式签名元数据
```

- `crates/pdf-core` 是唯一压缩/分析/预设/quick 配置事实源，不依赖 UI。文件/字节的分析、
  压缩与目标搜索公共 API 以及 `CompressionSettings(Overrides)`、`CompressionPreset`、
  `MAX_INPUT_BYTES`、错误/结果类型保持共享；CLI、GUI、FFI 不复制算法或内置预设表。
- core 内部分层仍为 `pdf/compressor.rs`（文档编排）、`encode.rs`（图像处理）、
  `search.rs`（逐图搜索缓存/探测/物化）、`target_size.rs`（搜索入口）、
  `workers.rs`（共享有界作用域线程池）。引擎加固细节保留在下文。
- `crates/pdf-compressor-gui` 直接调用 core。`AppView`/job/scheduler 管任务、最多 2 路并发分析与
  并发压缩调度、取消和 generation 检查；`app/view/` 管布局、皮肤和交互绑定（单元测试独立在
  `app/view/view_tests.rs`）。大队列（>16 项）使用 GPUI `uniform_list` 虚拟滚动；Toast 过期与
  外部路径排空为纯事件驱动（无空闲轮询）；进度刷新按节流合并；持久化 JSON 格式化在防抖后的
  后台线程执行，退出时同步落盘。密码只留在会话内存。
  成功输出经 `SessionOutputs` 登记（单次 `canonicalize()` 查白名单消除 TOCTOU），打开/定位仅对当前会话实际生成的产物开放并在后台执行。
- 原生设置页的 quick 卡复用 core 预设加载、迁移和原子写入；与 CLI 共用
  `quick-profile.json`、`preset-user-config.json`。两者在损坏或加载失败时均启用写保护，
  禁止普通保存静默覆盖，需重载或显式恢复默认解除保护；保存/重置全局预设后即时同步右侧 quick 视图。
  颜色模式以 grayscale/bilevel 字段组合表达，目标大小单位只在界面换算。
- 原生队列使用自己的 `gui-state.json`，只保存允许的路径/任务设置/外观字段，不保存密码。
  **不自动迁移旧 WebView/localStorage 队列**；共享 core 配置继续使用既有迁移链。
  安装器不删除旧用户配置、旧队列数据或压缩输出。
- 原生译文由 `locales/en.yml`、`locales/zh-CN.yml` 编译嵌入；错误/进度采用 `code + values`，
  展示时翻译，不从英文错误句子反推结构化字段。路径、技术 reason/detail 和未知码 fallback 原样保留。
- `xtask` 是原生交付工具，不是另一层业务壳；它不安装软件、不执行更新或发布到远程。

### 一次压缩请求

1. 原生视图/CLI 解析输入，调用 core 合并设置（overrides > 显式载荷 > 预设默认，并夹紧范围）。
2. 原生后台任务带取消标志和任务代际，按预算有界调度；取消请求已收到不等于任务/最终提交已结束。
3. 按目标大小选 `compress_pdf_to_target_size`，否则选 `compress_pdf_with_progress`；
   字节入口沿用同一核心路径，不重复实现搜索与编码。
4. core 发进度、检查取消；界面只接受仍属于当前任务的结果。原子提交前仍需取消检查。
5. 只有确实写出的输出才登记/启用打开按钮；不写更大结果、旧目标保留和独占临时文件纪律见下文。

### Android 与 FFI（保留的工程约定）

`pdf-core-ffi` 锁定 UniFFI 0.32.1，提供分析、压缩、目标搜索、取消/进度和预设/构建能力 DTO；
移动入口前置 512 MiB 与 PDF 头检查。它关闭 core 默认特性，避免桌面 zlib-ng/CMake 构建路径进入
cargo-ndk；桌面 GUI/CLI 继续使用默认特性。错误分类与字符串闭集测试不因换桌面框架而丢弃。

Kotlin 绑定仍生成到 `android/app/src/main/uniffi/`，`--check` 比对 freshness；Gradle 每个 variant
有自己的 Rust/JNI 输出，缺 NDK/ABI 库失败，不借用另一个 variant 的产物。单文件 SAF、会话密码、
DataStore、WorkManager 顺序链、前台服务、分享 URI 与取消 generation 约定继续维护。
Android 的旧本地/设备记录见 PLAN-1.0 的历史附录；不能据此声称新 API/设备或原生桌面已验收。
release APK 签名与桌面 minisign 分离，workflow 工件默认提供未签名 APK；F-Droid 元数据仍需独立校验。
本地签名与独立校验和示例（桌面 `SHA256SUMS` 不覆盖 Android APK）：

```bash
apksigner sign --ks <keystore> --out pdf-compressor_<ver>_android.apk \
  android/app/build/outputs/apk/release/app-release-unsigned.apk
sha256sum pdf-compressor_<ver>_android.apk > pdf-compressor_<ver>_android.apk.sha256
gh release upload v<ver> pdf-compressor_<ver>_android.apk pdf-compressor_<ver>_android.apk.sha256 --clobber
```

## 4. 测试与视觉证据

完整质量门、最新测试计数与本机实测状态统一维护在 **[TESTING.md](TESTING.md)**；
性能基准与优化前后数据见 **[BENCHMARK.md](BENCHMARK.md)**。
测试 fixture 共用 `crates/pdf-core/src/testutil.rs`，不复制确定性生成器，也不把重复 feature 轮次相加成独立总数。

原始参考截图保留在 `docs/screenshots/`；当前原生视觉测试入口是 `src/test_support.rs` 与
`app/view/visual.rs`。旧浏览器参考入口与早期 `spike.rs` 原型均已移除。

```bash
# 显式跑真实字体 + 原生 renderer 的 opt-in 截图；输出目录必须为全新空绝对路径
PDF_COMPRESSOR_VISUAL_OUT="/absolute/new-empty/native-visual" \
  cargo +1.100.1 test --locked -p pdf-compressor-gui --features jpx,cmyk-cms \
  app::view::visual::capture_ -- --ignored --nocapture --test-threads=1
```

每张原生图须记录 CSS 尺寸、DPR、实际字体解析/栅格验证、控件 bounds、fixture 和输入动作。
过滤矩阵不能零匹配成功；真实字体或 renderer 不可用必须失败，不退回假字体。交互/焦点测试要激活窗口。
截图输出和测试配置都要隔离，不能触碰日常配置；新增交互图放独立目录，不覆盖常规页面或原图。
图像比较可使用 `scripts/compare-gpui-visual.py` 的裁剪/叠图/ICC→sRGB 路径，不能用全图总分掩盖局部问题。
真实渲染不自动证明布局、字体、焦点、模糊/遮罩等视觉等价；未复核差异必须保留为待验收事项。

### 引擎加固要点（维护者备忘）


- **lopdf 0.45 是硬要求**（0.45.0 于 2026-09-13 升级并全门禁回归）：0.38 的
  `save_modern` 会把第 2 个及以后的 ObjStm 分配在
  xref `/Index` 枚举上界之外（`create_xref_steam` 以构造时的 `size` 为界），poppler 渲染
  时报 `Invalid XRef entry N`。升级前所有多 ObjStm 输出都带此警告；勿降级。
- **SkipPolicy**（`encode.rs`）：小流跳过阈值是文档级策略——图片对象数 ≥ 24 或显式
  灰度/G4 双级请求时解除（降到 6KB tiny 下限）。分析器的预估经 `image_is_actionable` 镜像同一
  套启发式，两边必须同步改，否则预估重新失真。
- **CCITT 输入解码**（`encode.rs`，feature `ccitt` 默认开启）：输入侧经 `ccitt_input_shape`
  收口两类可解码形状——纯 G4（K<0、无 `EncodedByteAlign`）与一维 G3（K=0）。G3 细分两路：
  `EndOfLine=true` 走 fax 自带 `decode_g3`（fill/EOL/RTC aware，要求 `!EncodedByteAlign`）；
  PDF 默认的无 EOL 形态走本地 1D MH 读码器（`decode_ccitt_g3_plain`，用 fax 公开的
  `maps::white/black` 码表 + `BitReader`，支持 `EncodedByteAlign` 逐行对齐）。**尾部先行位坑**：
  fax 的码表查找需要越过最后一个码的若干先行位，流恰好结束在最后一行时必须先在副本尾部补
  4 个零字节再解（零序列不是合法码前缀，截断流仍干净失败）。G3 二维（K>0）、flate 混合链、
  EOL+对齐组合保持 skip——判定收口在 `stream_filter_info` 的 `ccitt_decodable`，分析器自动跟随。
  输出侧按“近双级”判定（midtone 占比 ≤ 5%，`NEAR_BILEVEL_MIDTONE_FRACTION`）决定 JPEG 还是
  G4，连续调图永远走 JPEG。**0.10.0 语义**：`BilevelCodec` 默认 **CcittG4**（0.7.1 遗留的
  JBIG2 转码 18.6dB 损失根因即默认 JPEG 的文字边缘振铃）；双级路由只作用于**无色平面**
  （`!plane.color().has_color()`）——彩色平面（照片、带彩章的文档）一律 JPEG 保色，仅显式
  `grayscale` 折叠颜色（`wants_luma = grayscale || declares_gray`，后者把声明灰度流的解码器
  RGB 上采样折回亮度，灰度 DCT 扫描因此可达 G4 出口）；**分类在缩放之前**（重采样产生
  抗锯齿中灰，逐轮重判会在小上限下漂移），搜索轮把判定 memo 进
  `ImageSearchCache.plane_routes_bilevel`（缓存平面首轮塌缩后已是重采样态）；CCITT/JBIG2
  输入（解码必双级）在 G4 下豁免小流跳过（`skip_recompression_reason` 与分析器
  `image_is_actionable` 的 `g4_bilevel_input` 镜像）。目标大小搜索中 G4 无质量旋钮，产物按
  尺寸 memo 于 `ImageSearchCache::bilevel_product`，预算压力靠边长塌缩化解且出口粘滞。**JBIG2 门禁结论（2026-08，暂不引入）**：
  Rust 生态两个候选均非直接可用——`jbig2enc-rust` 声称 MIT OR Apache-2.0，但默认开启的
  `symboldict` 特性含改编自 djvulibre 的代码（GPL 传染风险）、仓库无独立 LICENSE 文件、
  且是对 AGPL-3.0 的 C 版 jbig2enc 的移植；`jbig2enc`（tagawa0525/jbig2enc-rs，Apache-2.0）
  自称 reimplementation，但算法源自同一 AGPL 原版，衍生关系未经验证。本项目以 MIT 分发
  二进制，在出现可验证清洁来源的实现前保持 G4 唯一双级出口；如需 JBIG2 再按
  T.88 规范自研 generic-region 编码器（无符号字典，收益约 10-25%，约 2-3 周）另立决策。
- **目标大小搜索的逐图质量分配**（`encode.rs`）：搜索轮内（`search_cache.is_some()`）按解码
  后平面的细节分层给质量偏移——平面细节分（`plane_detail_score`，按 4 像素步长采样的平均
  luma 梯度）< 8 视为平坦（q−12），> 25 视为高细节（q+6），夹在 [10,100]。平坦内容低质量
  几乎无感且省字节，预算花在细节图上；非搜索模式严格用用户设定的 q。偏移是（流,边长,灰度）
  的确定性纯函数，探测估计与物化编码保持字节一致（`target_size_search_produces_reproducible_output`
  钉死这一点）。
- **灰度/G4 设置链路**：`grayscale: bool` + `bilevel_codec: BilevelCodec`（"jpeg"/"ccitt-g4"
  字符串序列化格式；**0.10.0 起默认 ccitt-g4**，配置 v3 迁移把 ≤0.9 物化的
  then-default `"jpeg"` 重置为缺省）；GUI 的“色彩模式”三态选择在 `app/settings.rs` 与原生设置视图
  里映射成这对字段（黑白 = grayscale+G4；quick 原生面板自 0.10.0 要求
  grayscale **且** g4 才算黑白——默认 g4 不得把彩色档读回成黑白）。CLI 为 `--grayscale` /
  `--bilevel g4`（后者已入 `split_quick_inputs` 的 `VALUE_FLAGS`）。
- **quick 模式配置档案**（`quick_profile.rs`）：`<os-config-dir>/pdf-compressor/
  quick-profile.json`，GUI 设置视图的“右键快速压缩”区块写入（复用 core 的加载与原子保存函数），CLI `quick` 子命令读取。字段优先级：显式 CLI 参数 >
  配置档案 > 内置默认（`CompressionSettingsOverrides::or_else` 逐字段回落）；档案缺失或
  损坏时 quick 静默回退默认值（stderr 警告），绝不因配置失败。面板里选择预设（含
  自定义预设）会把该预设的参数物化进档案——预设的百分比边长按共享参考边
  `DEFAULT_REFERENCE_IMAGE_EDGE_PX`（3200px）折算成绝对像素，因为 headless 路径没有
  逐文件分析参考。
- **预设档案**（`PresetProfilePayload` / `preset-user-config.json`）：每个预设携带完整
  参数组（质量、最大边长百分比、四个开关、灰度/双级编解码）。旧配置文件只有两个
  字段也能解析——新增字段全为可选，按 core 解析与原生视图校验回填内置默认。
- **目标大小搜索**（`target_size.rs`）：经典二分求“适配预算的最高质量”；整个质量范围
  失败才收缩边长，且新边长下 `hi` 重置为触发塌缩的质量（不是用户质量）。best-effort
  兜底取“estimate 最小的探测参数”。**中间探测轮的 materialize 禁止 renumber**——
  `save_and_build_response_with_renumber(…, false)`：renumber 会使搜索条目持有的
  object id 全部失效，后续轮（或最优轮恢复）会在陈旧 id 上插入流，产出内容错乱的文件。
- **加密守卫与密码支持**（`pdf/mod.rs`）：三个入口都接受 `password: Option<&str>`
  （`load_document` 走 lopdf 的 `load_with_password`）。空密码自动解锁的 owner-only 文档
  放行并通知（输出为明文）；未给密码的用户密码文档报 `PasswordRequired`
  （`error.passwordRequired`），给了但错误报 `WrongPassword`（`error.wrongPassword`——lopdf
  加载期直接 Err `InvalidPassword`，在 `load_document` 映射）。GUI 在选中任务的错误为这两
  个码时弹原生密码对话框（`app/view/overlays.rs`），提交后带密码重跑分析（密码仅会话内存，永不进持久化队
  列）；CLI 为 `--password`（quick 模式一个密码作用于整批，注意 shell 历史可能记录）。
- **不写更大输出**（`compressor.rs::save_and_build_response_with_renumber`）：先在内存
  序列化再比较原件，未胜出时不落盘、`output_path` 置空（原生视图据此禁用打开/显示），
  并附 `compress.warning.outputNotSmaller` 通知。
- **通用流去重**（`compressor.rs::dedupe_identical_streams`）：全字典等价 + 内容逐字节
  相等才合并（lopdf `Dictionary` 是 IndexMap 保插入序，指纹/校验都做了序无关处理；
  字典内引用按目标 id 比较——同目标可合并、不同目标不合并，天然覆盖 SMask/ICC 数组）。
  合并走**入边引用改写**后删除重复对象（`dedupe_apply_replacements`），不再留
  “间接对象体内是裸引用”的 stub；该形态虽被多数阅读器容忍，但不符合规范。
- **未引用资源清理**（`resources.rs`）：解析页与 Form 的内容流（`Tf`/`Do` 操作数），
  删除从未被引用的 `/Font`、`/XObject` 条目，孤儿对象由保存时 `prune_objects` 兜底。
  **保守失败**：带 /AP 的注解、/Pattern 非空、Type3 字体、Form 缺自身 /Resources、
  名字在当前字典解析不到（可能依赖继承回退）、内容解码失败——任一命中即整页保留。
  逐页独立 /Resources 与共享 /Resources 对象（按 id 分组取名字并集）都支持。
- **色彩空间解析**（`colorspace.rs`）：`optimize_image_stream` 处理已移出文档的流，
  ICC 的 `/N`、Indexed 查找表、资源字典 `/ColorSpace` 名字别名都必须在
  `prepare_document` 阶段（文档完整时）解析成 `ImageColorSpaceInfo` 并随
  `ImageTask`/`ImageSearchEntry` 携带。别名表取全部资源字典的并集，同名不同值
  视为歧义弃用。重建流时若通道数匹配则**保留原 ICC 数组**（profile 不丢），
  Indexed 输出声明基色空间；灰度/G4 转换导致通道数变化时回退 Device 名。
- **CMYK（0.6.0 起 opt-in；0.7.0 起为渲染器校准的真转换；0.8.0 起默认开启）**：
  ICC N=4、`DeviceCMYK`
  名、CMYK 基 Indexed 统一经 `DecodeColorSpace::Cmyk` 解析，四条路径（raw/Indexed/
  DCT/JPX）汇入同一转换 chokepoint `cmyk::cmyk_samples_to_rgb`：
  - **`cmyk-cms` feature 开启**（release/AUR 包）：带 ICC 的图经 Little CMS 按嵌入
    profile 转换——与 poppler 为同一文件构建的 transform 完全同构（profile→内建
    sRGB，Relative Colorimetric + 黑点补偿，`Transform` 按线程缓存）；无 profile
    （DeviceCMYK 名、JPX、CMYK 基 Indexed）与无效 profile 回退到 **xpdf 系 16 项
    SWOP 近似矩阵**——poppler（`GfxDeviceCMYKColorSpace`，未配置 default CMYK
    profile 的 pdftoppm 默认态）与 PDFium 的逐样本解释，含其“截断后 clip”的舍入。
    矩阵参考值已用 poppler 26.08 计算钉死在测试里。
  - **feature 关闭**（默认构建，0.8.0 起）：**拒绝彩色路径转换**——朴素减色公式与
    渲染器 CMS 解释存在 ≈7.6dB 系统偏差（Adobe YCCK 夹具实测），宁可保持原图
    也不偏色（`converts_cmyk()` 只放行灰度/G4 的亮度坍缩意图，公式仅作其输入）；
    跳过原因指明需以 `cmyk-cms` 特性重建。
  - **DCT 极性（2026-09 实证）**：poppler/PDFium 把 4 分量 DCT 解码输出直接当
    0=无墨消费——transform-0 样本透传、YCCK 按 libjpeg `ycck_cmyk_convert` 语义
    （`cmy = 255 − YCbCr⁻¹(stored)`，K 透传）；历史上的"Adobe 反相"读法并不被
    渲染器应用。`decode_dct_cmyk_stream` 以 zune-jpeg 原始平面（输出色彩空间设为
    与输入相同即跳过其内置 CMYK→RGB 折叠）+ 上述极性还原实现。
  - **验收门禁**（`cmyk_fidelity_matches_poppler_render`，cms 门控 + pdftoppm 存在
    时）：CGATS TR 001（CC0，`assets/cgats001-cmyk.icc`）嵌入 ICC N=4 的 raw 与
    Adobe YCCK DCT 双夹具，conservative 档 + 开关开启压缩，poppler 渲染前后
    PSNR ≥25dB；实测 ≈54.6dB（0.6.0 朴素基线 ≈7.6dB）。
  - **开关与预估**：`cmyk_conversion`（CLI `--convert-cmyk`/`--no-convert-cmyk`、
    GUI 设置卡）自 0.8.0 起**默认开**——release/AUR 包自 0.7.0 起稳定携带 cms
    转换，opt-in 使命完成；feature-off 构建无论开关一律拒绝彩色转换（见上）。
    灰度/G4 请求隐式开启（`settings.converts_cmyk()`）；gate 在
    `optimize_image_stream` 统一拦截 raw/Indexed/DCT/JPX（`declares_cmyk`），
    `/Decode` 自 0.7.1 起按可归一化形状（单位/反相）在解码阶段折叠，不可归一化
    （部分区间、奇数长度、通道不符）保持 skip；分析器按构建的默认姿态镜像
    （cms 构建计为可压缩，feature-off 排除，宁低勿高）。重建流声明 `DeviceRGB`，
    CMYK 的 ICC
  profile 不随行（通道数已不符），但 ICC 字节在解析阶段提取随 `ImageTask` 携带
  到 worker（与 JBIG2 globals 同款预解析模式，仅 cms 构建提取，4MiB 上限）。
- **JPX（JPEG 2000）解码**（`jpx.rs`，feature `jpx` **默认关**，减少默认编解码依赖；桌面 GPUI/CLI release 与 AUR 包以
  `--features jpx,cmyk-cms` 启用）：走
  `jpeg2k` crate（0.10，MIT/Apache）→ `openjpeg-sys` 1.0.x（BSD-2）——**vendored
  OpenJPEG 用 `cc` crate 编译并静态链接**，无运行时 libopenjp2 需要随安装包分发
  （2026-09 spike 结论）。注意：默认构建并非纯 Rust——workspace 的
  flate2/zlib-ng 后端（libz-ng-sys）经 **cmake** 构建 C 代码（zng/cmake.rs，
  无 cc 回退），净环境需安装 cmake（0.11.0 复核修正；PKGBUILD.source 的
  makedepends 已列）。三路线评估中的“链接系统库”因此弃用——静态链接彻底消解了
  Windows/macOS 打包风险。门禁收口照 CCITT 模式：`jpx_input_shape` 只看流字典
  （尺寸 1..=65535、无 DecodeParms/Decode、单元素过滤链），分析器经
  `stream_filter_info::jpx_decodable` 自动跟随；解码侧再校验码流尺寸与字典一致、
  分量无 alpha/精度 ≤16；子采样分量（dx/dy>1）0.7.0 P2 起支持——OpenJPEG 按
  分量自身网格返回，解码侧双线性上采样到全网格（poppler 对这类码流直接拒渲
  "Component has different WxH than component 0"，没有可对齐的渲染解释，按
  JPEG 2000 规范语义：SYCC 声明 + 三分量做 BT.601 逆变换，其余保持平面语义）。
  分量数决定色彩：1→灰、3→RGB、4→CMYK（走
  上面 CMYK 段的校准转换，JPX 无 PDF 级 ICC 时用 SWOP 矩阵）；码流自带的 MCT 已被 OpenJPEG 逆变换，按 `opj_decompress`
  的口径对待。`/DecodeParms`（规范未定义）与 `/Decode` 数组保持 skip。
  夹具 `assets/jpx-sub420.{jp2,j2k}`：4:2:0 中性色度 → 上采样+SYCC 后 RGB≡luma
  是精确锚点（`scripts/make-jpx-fixtures.sh` 再生）。
  **/SMask 为 JPX/DCT 编码（同 P2）**：`decode_smask_gray` 复用主解码器（DCT 走
  image crate、JPX 走 jpeg2k 单分量路径），此前这类图整图跳过；重建后的蒙版与
  非 DCT/JPX 蒙版同款（flate 灰度平面，`/Decode [1 0]` 归一化照旧）。
  **fuzz 强化**：`fuzz_targets/jpx.rs` 把任意字节包成最小合法 PDF 的 JPXDecode
  流并填充到小流跳过阈值之上，确保每次迭代都真正进入 C 解码（通用 pipeline
  target 无法从随机字节演化出带 JPX 流的合法 PDF）；CI 各跑 45s。夹具码流
  committed 在 `assets/jpx-*.j2k/.jp2`（`scripts/make-jpx-fixtures.sh` 再生，
  lossless，与 testutil 的参考平面逐像素一致）。worker 池内存估计对 JPX 按
  19 字节/像素（OpenJPEG 每分量 4 字节采样 + 组装平面）计。JPX 的 4 分量
  （CMYK）解码受 `converts_cmyk()` 门控（`decode_jpx_stream` 的 `allow_cmyk`
  参数），关时不解、整图保持。
- **JBIG2（T.88）输入解码**（`jbig2.rs`，**纯 Rust 无 feature 门控**——
  `hayro-jbig2` 0.3，Apache-2.0 OR MIT，hayro PDF 渲染器同源，T.88/T.30 全
  量，edition 2024 → rustc 1.85+，本仓库 MSRV 1.88 兼容）：扫描文本页的最后
  一个输入编解码盲区。门禁照 CCITT/JPX 模式收口于 `stream_filter_info`
  （单元素链、尺寸 1..=65535、无 DecodeParms/Decode）；`/JBIG2Globals`
  共享符号字典段在 `prepare_document` 阶段（文档完整时）取出 bytes，经
  `ImageTask`/`ImageSearchEntry` 随流携带到 worker（与 ICC 色彩空间同款的
  预解析模式），`Image::new_embedded(data, globals)` 解码。解码走本地
  push-based sink（`PlaneSink`）直组 8 位灰度平面（黑=0，与 G4 出口同极性），
  近双级平面自动落 G4/JPEG 出口。**注意**：符号压缩的 JBIG2 文本页常比 G4
  重编码更小——"不写更大输出"规则会正确拒绝无收益转码（集成测试因此用
  target-size 模式物化输出做渲染验证）。夹具：conformance 语料的真实 A4 扫描
  页（sequential 组织）剥去独立文件头转 embedded 形态，committed 于
  `assets/jbig2-scan.bin`（`scripts/make-jbig2-fixture.sh` 再生并打印页尺寸）；
  无许可可用的编码器可派生独立像素真值，保真锚点是 poppler 渲染对比门禁。
  **输出侧维持 JBIG2 门禁结论（2026-08 备忘录）**：G4 仍是唯一双级出口。
- **线性化（Fast Web View）暂缓**：lopdf 0.45 的 `SaveOptions::linearize` 仍是**空壳**——
  `save_with_options` 完全忽略该标志（writer 无任何 hint 表/首页分区逻辑，仅
  `object_stream.rs` 里有个“已是线性化文档”的读取侧判断）。自研需按 PDF 32000
  Annex F 实现 hint 流与对象分区，属多周工程；等 lopdf 上游实现或单独立项。
- **字体子集化**（`fonts.rs`，feature `subset-fonts` 默认开、设置 `subset_fonts`
  默认关）：覆盖 Type0→CIDFontType2→FontFile2（TrueType 轮廓）与
  Type0→CIDFontType0→FontFile3（CFF 轮廓：`/CIDFontType0C`、被误标的
  `/Type1C`、`/OpenType` 包装）且编码为 Identity-H/V 的字体。typst
  subsetter 按字形 id 保留并剥离 cmap，故子集只能作 CID 字体——**内容流零改写**；
  **`/W` 数组保持不动**（宽度以 CID 为键，ISO 32000 表 115，CID 未变则原数组
  仍然正确——曾按新 GID 重映射，PDFium/Acrobat 系会查表失败，已修正）。
  TrueType 侧用生成的 `/CIDToGIDMap` 流桥接新字形编号（BE u16 per CID）；
  **CFF 侧没有这个键——字体自身的 charset 就是 CID→字形映射**，而 subsetter
  重建 charset 时用恒等映射且不保留原 CID，故走 `cff.rs` 的桥接：解析原
  charset 得到 cid↔gid 双向表（重复 CID、解析不出的 CID、SID 键控程序都整个
  放弃）→ 裸 CFF 包一层最小 OTTO 喂给 subsetter → 从输出的 OpenType 里抽回
  `CFF ` 表 → 尾部追加 format-0 charset 把每个保留字形的原 CID 还给它 →
  改写 Top DICT 的 charset 偏移（subsetter 固定写 5 字节整型操作数，改偏移
  不引起任何位移）→ 以 `/CIDFontType0C` 重嵌。注：subsetter 重写的 ROS 恒为
  Adobe-Identity-0，字形查找走 charset 不走 ROS，PDF 的 CIDSystemInfo 保持
  原样（Identity ordering 的字体天然一致；Adobe-Japan1 等非 Identity ordering
  的 ROS 会变成元数据失配，主流渲染器不据此查字形，属已知取舍）。
  字形收集解析 Tf/Tj/TJ/'/" 操作数（当前字体状态跟踪 + Form 递归）；任一 `Tf`
  名字在当前资源字典解析不到（可能是继承回退）、选中 Type3 字体（其字形程序是
  本模块不遍历的内容流）、页面带 /AP 注解外观流、或字体程序被非候选字体（如
  简单 TrueType/Type1）共享（消费映射 FontFile2+FontFile3 都算）→ **整轮放弃**。
  共享同一字体程序的多个候选 Type0 字体取字形并集、子集化一次。测试字体：
  `assets/test-font.ttf`（pyftsubset 生成，77 字形，gid 常量见 `testutil.rs`）
  与 `assets/test-font-cid.cff/.otf`（Source Han Serif CN 的 CID 键控子集，
  40 字形、刻意非恒等 charset，`scripts/make-cff-fixture.sh` 再生——改字形集
  必须连同 `TEST_CFF_CID_*` 常量一起改）；勿手改。CFF 路径有 poppler
  （pdftoppm）渲染比对门禁兜底（工具缺失时跳过）。老 PFB Type1（FontFile）
  与简单字体 + Type1C（单字节编码经 /Encoding 差异映射，subsetter 转 CID 键控
  后单字节码不再可用）不支持，保持跳过。
  （2026-09 调研备注：subsetter 0.2 即支持 CFF 轮廓并把 SID 键控转 CID 键控，
  无需新依赖、无 JBIG2 式许可障碍，据此把 CFF 子集化提进 0.6.0 实现。）

## 5. 代码与兼容性约定

- Rust lints 由根 workspace 统一，日常与 CI 使用 `--locked`；GUI 依赖升级必须同时复核 controls、
  platform、assets 的类型体系，不能只修到“能编译”就宣称功能/视觉等价。
- 新业务能力先在 core 落地并测试，GUI/CLI/FFI 只作适配。用户可见文案进原生两份 locale，
  后台结果保持结构化错误和取消边界；输出所有权与配置失败恢复不得靠界面补丁绕过。
- preset/quick 默认值来自 core，共用百分比边长和绝对覆盖语义；任何默认值变更须记录迁移，
  不能把“接口/格式兼容”误写为所有历史默认值被冻结。
- 测试禁止使用真实用户配置/密码/输出；下载文件各用新空目录，脚本在别处，Python 读取用 `-I`。
  保存/清理只处理自身明确拥有的文件，不按名称前缀扫用户目录。

### 补充引擎兼容性记录
- **预设表**唯一事实源在 `pdf-core/src/pdf/settings.rs` 的
  `CompressionPreset`（质量 72/60/46、上限 84/68/52%、conservative 保留
  元数据、maximum 子集化字体）。GUI/CLI 直接读取 core 的预设事实源，
  不再维护前端 JSON 镜像；修改默认值须同步配置迁移与用户指南。上限语义为"文档最大图边的百分比"，
  `resolve_max_image_size_px` 在两条压缩入口（含目标搜索）加载文档后解析；
  `--max-edge` 与保存了像素的旧 quick 档案走绝对覆盖。
- **双入口核心** `compress_document`（compressor.rs）：输入源（文件/字节）
  × 输出策略（写文件/直通字节）参数化，目标搜索侧对应
  `run_target_size_search`；新入口遵循同一模式（bytes 目标搜索 =
  `compress_pdf_bytes_to_target_size`）。
- **e2e 契约**在 `crates/pdf-core/tests/cli_e2e.rs`：改 CLI 的进程级行为
  （流纪律、退出码、stdin 限量、互斥报错）必须同步更新；2GiB 超限探针
  默认 `#[ignore]`（`cargo test -p pdf-core --test cli_e2e -- --ignored` 手动跑）。
- **诚实性三件**：core 的编译特性提供构建能力，GUI
  对 feature-off 构建的 CMYK 开关给提示；`analyze_pdf_with_progress` 接受
  可选设置上下文（预估按调用方开关计算，None = 默认姿态）；分析器/压缩器
  共享 `document_max_image_edge` 参考边扫描。
- **保真类测试**用 `no_downscale()`（tests.rs）固定绝对上限，与 percent
  语义的缩放解耦；percent 语义自身的回归靠
  `percent_preset_adapts_the_cap_to_the_document_edge`（经 appliedProfile
  通知断言解析结果）。
- **AUR 双包定夺（P2 复审）**：保留 `-bin` + 源码包双维护——源码包服务
  AUR 社区偏好，aur-publish 工作流已同时渲染两份模板，边际成本极低；
  两份模板均使用原生 GPUI/CLI 与相同安装布局。

- **CMYK APP14 极性（2026-09-20 调查定论，旧 1.0 计划中的 B1 历史记录）**：zune-jpeg
  与 poppler 的 DCTStream 一样，在解码内对 Adobe APP14 标记的 4 分量流做
  反转——引擎拿到的 CMYK 平面永远是明文 ink（0=无墨），Photoshop 产出的
  反转存储不会被误读。双夹具（明文/反转存储，make-cmyk-app14-fixture.sh
  确定性再生）与像素级钉子 `adobe_app14_cmyk_polarity_matches_poppler`
  钉死该约定；cmyk.rs 的两处历史矛盾注释已改写。


### 引擎暂缓项：保留的历史技术边界

以下保留 2026-09-16 的核验依据；不是对 2026-12-18 全部上游状态的再次审计。解锁仍须新源码/真实语料证据。

- **线性化（Fast Web View）**：
  - 事实：lopdf 0.45.0 源码复核——`SaveOptions::linearize` 字段存在但
    `writer.rs` 从不消费（全库唯一引用是读取侧 `is_linearized` 探测，
    用于把 Catalog 排除出 ObjStm）；仍是空壳，上游无公开路线。
  - 收益侧：线性化服务 HTTP 字节范围的渐进渲染；本工具是桌面压缩器，
    产物在本地消费，上传分享场景由服务端优化器与整文件下载主导，
    首屏收益不可达。零用户请求。
  - 成本侧：ISO 32000 Annex F 的 hint 表 + 首页对象分区 + 与 save_modern
    的 ObjStm 打包交互，多周工程；写错的 hint 比不线性化更糟（阅读器
    对失配容错差），风险落在每一份输出上。
  - 解锁条件：上游实现，或出现真实的网络分发场景需求。
- **JBIG2 随机接入组织（输入）**：
  - 事实：hayro-jbig2 0.3 的 embedded 入口 `new_embedded` 内部走
    `parse_segments_sequential`——只解析顺序组织；支持两种组织的
    是文件格式入口 `new`（Annex D.1/D.2），PDF 流内嵌形态（D.3）未覆盖。
  - 失败模式有界：门禁跳过 → 整图保持原样、分析器如实报告不可行动，
    无损坏风险；主流量产路径（jbig2enc 系、扫描 OCR 栈）的 embedded
    输出以顺序组织为主。
  - 解锁条件：真实语料出现（issue 附样本）→ 向 hayro 提 D.3 随机接入
    支持或本地补段解析。
- **JBIG2 输出编码**：
  - 事实（2026-09-16 复核）：唯一成熟的 Rust 编码器 LegeApp/jbig2enc-rust
    （0.5.3）README 自认"符号匹配路径含改编自 djvulibre 的代码，启用该
    功能的二进制可能带 GPL 影响"、仓库无独立 LICENSE 文件、原仓库已于
    2026-08-23 归档（迁入 Lege monorepo，provenance 更难溯源）；
    tagawa0525/jbig2enc-rs 的 README 已指引用户改用 LegeApp，且其算法
    源自同一 AGPL 原版。MIT 分发 binary 下全部不可用。
  - 成本/收益：自研 T.88 generic-region（无符号字典）约 2-3 周，对 G4
    增益约 10-25%；0.10.0 P0 把近双级默认出口翻成 G4 后，该增益只是
    双级内容尺寸上的一小段进一步缩减。
  - 解锁条件：出现可验证清洁来源的实现（重写符号匹配、有 LICENSE
    文件、provenance 可溯），或双级内容的尺寸投诉使这 10-25% 变关键。
- **简单字体子集化（Type1/PFB、单字节编码简单字体）**：
  - 事实：typst subsetter 只产 CID 键控字体（glyph id 键控、剥 cmap）；
    简单字体经 `/Encoding` 差异映射按单字节码寻址字形——复用 subsetter
    就必须改写内容流的全部文本操作数，Type0 路径"内容流零改写"的
    架构优势恰是子集化的存在理由；裸 PFB Type1 在 Rust 生态没有任何
    subsetter。
  - 收益侧：现代产 PDF 的内嵌字体以 Type0/CID 为主（已覆盖），简单
    字体多为早期产物且字符集小；现护栏对不候选字体整轮放弃，正确性
    无虞。
  - 解锁条件：出现保留简单编码的 Rust subsetter（pyftsubset 的
    simple-font 能力对等物）。
- **2GiB 流式**：
  - 事实：`MAX_INPUT_BYTES = 2 GiB`（compressor.rs），文件与 stdin 两条
    入口都在缓冲前预检并报 `error.inputTooLarge`（e2e 钉死，含 2GiB
    `--ignored` 探针）；峰值内存 ≈2× 输入（0.9.0 管道归还原缓冲后）。
  - 成本侧：PDF 的 xref 是随机访问结构，单遍流式要求增量解析 + 延迟
    物化 + 流式写出——与 0.9.0 刚收口的内存核心 `compress_document`
    架构相抵触，多周重写且全部保真门禁要重锚。
  - 收益侧：>2GiB 的 PDF 极罕见（通常意味着损坏或特殊归档）；失败
    模式是友好报错而非崩溃。零用户请求。
  - 解锁条件：真实大文件场景的用户报告。
- **PDF/A**：
  - 目标冲突：balanced/maximum 默认 `stripMetadata: true`，而 PDF/A
    要求 XMP 元数据——合规输出与压缩诉求同源于"删东西"，只能取一
    （合规模式 = 保守档且全关清理，产品定位随之漂移）。
  - 无验证器：Rust 生态没有 PDF/A 一致性校验器（veraPDF 是 Java）；
    按"诚实性"原则，无法验证的合规声明不可发布。
  - 零用户请求；解锁条件：明确的归档场景需求 + 可用的校验路径。


### 依赖健康：历史追踪与当前复核义务

下面是 2026-09 的锁定与供应链记录，日期/版本仅描述当时状态。发布前须按当前 Cargo.lock、vendor 源码和上游安全公告重新复核；cargo audit 没有条目不能证明没有 C 库 CVE。


- lopdf 0.45.0（2026-09-13 升级）：上游本版带 xref 解析限界与解析失败重建
  类加固，降低同类深嵌套/畸形结构的风险面（RUSTSEC-2026-0187 补丁版为
  0.42.0，历版均不受影响）；`save_modern` 加密 PDF 损坏
  bug（上游 #479）不适用——本引擎在写出前已剥离 `/Encrypt`。cargo audit
  在 CI 每次推送执行，保持观察。
- **vendored OpenJPEG 2.5.3 携带 CVE-2025-54874（0.11.0 复核，追踪中）**：
  openjpeg-sys 最新版 1.0.12 vendored 2.5.3，处于 CVE 影响区间
  （2.5.1–2.5.3，`opj_jp2_read_header` 短流 OOB 堆写，CVSS 9.8）；上游
  OpenJPEG 2.5.4（2025-09-20）已修复，但 openjpeg-sys 尚未发布携带修复的
  版本（index 最高 1.0.12，无 RUSTSEC 条目，cargo audit 不报警）。现状
  缓解：暴露面仅在 `jpx` feature 的发布产物，入口有 `jpx_input_shape`
  字典闸门 + 专用 fuzz target（sanitizer 构建）；修复不可上游化，卸载
  `jpx` 会静默放弃一类扫描件的压缩（失败模式为保持原样，安全）。**解锁
  条件**：openjpeg-sys 发布 vendored ≥2.5.4 的版本即升级（例行
  `cargo update -p openjpeg-sys` + 全门禁回归）；若期间出现利用报告，
  临时关闭 release/AUR 的 `jpx` feature。复查记录：2026-09-20 复查一次，
  index 最高仍为 1.0.12（vendored 2.5.3），上游未发修复版——维持追踪。


## 6. 原生构建与打包

```bash
cargo +1.100.1 run --locked -p xtask -- paths --target x86_64-unknown-linux-gnu
cargo +1.100.1 run --locked -p xtask -- build --target x86_64-unknown-linux-gnu
cargo +1.100.1 run --locked -p xtask -- stage --target x86_64-unknown-linux-gnu
cargo +1.100.1 run --locked -p xtask -- bundle --target x86_64-unknown-linux-gnu --format all
cargo +1.100.1 run --locked -p xtask -- verify --target x86_64-unknown-linux-gnu --format all
# package 串联 build/stage/bundle/verify；本地默认不生成已签名发布元数据
cargo +1.100.1 run --locked -p xtask -- package --target x86_64-pc-windows-msvc --format nsis
cargo +1.100.1 run --locked -p xtask -- package --target universal-apple-darwin --format all
```

`build/stage/bundle/package/verify` 采用 `--target TRIPLE`；打包/验证格式为
`all|deb|appimage|nsis|dmg|app-tar`，不是任意 triple/任意扩展名。mac universal 构建两个真实 target 再合并。
`paths` 返回 JSON。CI 显式设置 `CARGO_TARGET_DIR`；本地从 Cargo metadata 解析，不硬编码仓库 `target/`。
工作目录为 `<target_directory>/xtask`，stage 为 `stage/<target>`，产物为 `dist`；
已有 stage/output 只在明确 `--force` 时替换，不能清空任意旧目录。`stage` 不重新编译，且须验证构建记录和布局；
`bundle`/`verify` 检查最终载荷，而不是只检查文件存在、后缀或 setup 文件名。

| 类型 | 1.0 资产名 |
| --- | --- |
| Debian | `PDF.Compressor_1.0.0_amd64.deb` |
| AppImage | `PDF.Compressor_1.0.0_amd64.AppImage` |
| Windows NSIS | `PDF.Compressor_1.0.0_x64-setup.exe` |
| macOS DMG | `PDF.Compressor_1.0.0_universal.dmg` |
| macOS 更新归档 | `PDF.Compressor.app.tar.gz`（避免 GitHub Releases 空格改名；内部单一根目录仍为 `PDF Compressor.app/`） |
| Arch | `pdf-compressor_1.0.0_amd64.pkg.tar.zst` |

产品名仍为 PDF Compressor，identifier 为 `com.cosct.pdfcompressor`。Linux 布局保持
`/usr/bin/pdf-compressor` 与 `/usr/bin/pdf-compressor-cli`；mac CLI 保持
`PDF Compressor.app/Contents/Resources/binaries/pdf-compressor-cli`；Windows 主程序仍安装为
`app.exe`，CLI 为 `binaries\pdf-compressor-cli.exe`。图标在 `packaging/icons/`，法律文本在
`packaging/licenses/`，完整 Apache/Lucide 许可证与项目 LICENSE/THIRD-PARTY-NOTICES 随包交付。

### Linux 本机产物与 ABI 边界

本机 Linux 构建的 AppImage 仅随包携带用户态依赖（不打入宿主 `libEGL`/`libvulkan`/`libwayland-client`），
Arch 包包含 `provides`/`conflicts` 与三档图标（32/128/256），均保持 unsigned（不生成生产签名 manifest）。
本机 ELF 的 **GLIBC floor 为 2.44**，不能宣称 Ubuntu 22.04 通用兼容；官方 CI 须在旧 baseline 上独立构建验证。
部署工具内置旧 strip 不支持 RELR，经固定源码确认使用 `NO_STRIP` 保留依赖部署与 RPATH。
最新构建与载荷验证结果见 [TESTING.md](TESTING.md)。

### Windows 独立安装器

`packaging/windows/installer.nsi` 只接受四个构建 define：`VERSION`、`PAYLOAD_DIR`、
`OUTPUT_FILE`、`ICON_FILE`。它显式复制 GPUI/CLI 与拥有的法律文本，不依赖旧模板/hooks，不递归复制未知载荷。
`app.rc` 的 icon group/版本资源使用 ID 1；native build 提供 ICON_FILE、VERSION_STRING、VERSION_COMMA。

当前用户默认保留旧安装目录；旧登记通过 HKCU 两 registry views 的严格元数据/路径/实际 PE 信息发现，
不猜卸载 key，不执行旧 uninstaller。`/P` 是 passive，不是 PID；`/S /UPDATE /R /ARGS` 保留旧 updater 语义。
可选 `/PID=<decimal>` 必须在 `/ARGS` 前，helper 持有同一进程 handle、核对实际 executable 恰为
该安装路径 `app.exe` 后才终止；禁止按 `app.exe` 镜像名扫杀。删除仅限 marker-owned 固定文件、
匹配的快捷方式/注册表值和空目录，不删除用户配置、输出或任意旧目录。
这些是实现边界；新/旧真实 Windows 产物的升级、重启参数和卸载仍需 Windows 基线实测。

### Arch 与文件管理器集成

```bash
bash scripts/build-arch-bundle.sh --gui /absolute/stage/pdf-compressor \
  --cli /absolute/stage/pdf-compressor-cli --output-dir /absolute/target/xtask/dist \
  --target x86_64-unknown-linux-gnu
bash packaging/nautilus/test-install.sh
```

Arch 脚本只消费已有 amd64 GPUI/CLI，从根 package.json 取版本并校验 GUI manifest/metadata；
默认路径从 Cargo target_directory 解析。明确 staged-only 输入时可在无 Cargo 容器打包，不下载依赖或重编译。
原始输入脚本的 ELF/布局检查不是发布来源证明；正式包必须使用同一已验证源码构建的 GUI/CLI。
AUR `-bin`/源码两模板及 `.SRCINFO` 同步维护，源码包保留 CMake，去掉前端构建与 WebKit 依赖。

| 平台 | 机制与所有权 |
| --- | --- |
| KDE Dolphin | KIO ServiceMenu 随系统包安装 |
| Nautilus/Nemo | 完整五个 CLI 脚本及 install.sh 随包放 `/usr/share/pdf-compressor/nautilus/`；用户明确执行安装，支持 `--scripts-dir`/`--dry-run`，只卸载拥有的脚本 |
| Windows Explorer | 自有 NSIS macros 写当前用户 PDF 子菜单；不改 PDF 默认 open verb，清理须匹配实际 CLI/安装路径 |
| Finder | Quick Action 用户级安装；plutil 写 plist，Bash `%q` 引用 CLI，支持 `--services-dir`/`--dry-run`，不递归删除未知 workflow 文件 |

脚本测试使用临时绝对目录，不在真实 Nautilus/Services 目录执行。包管理器与 xtask 不替用户安装这些用户级入口。

## 7. 发布与更新的信任边界

`packaging/release.json` 保存产品/路径/固定 Releases URL、旧更新公钥等元数据。
原生更新仅在用户手动检查时请求有界清单并比较版本，打开固定项目 Releases；不自动下载、安装、
退出或重启，不把清单中任意 URL 当执行目标。清单 signature 非空不是验签成功，也不是系统身份签名。

release workflow 支持 `workflow_dispatch`：默认只构建 workflow artifacts，不签名或改草稿。
只有显式 `upload_to_draft=true`（或授权的 tag push 发布分支）进入签名/草稿分支；tag 指向的 commit
必须等于构建源码，且只能创建/替换 draft，不能覆盖 public release。试跑不能 push、retag 或 publish。

签名工具使用固定 SHA 校验的 minisign 0.12；`xtask finalize` 在所有六类真实资产齐全后，
独立验签并生成 latest.json、签名与 SHA256SUMS。本地 package 不假造签名，也不把测试 fixture 当发布产物。
旧环境变量 `TAURI_SIGNING_PRIVATE_KEY` / `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 保留以维护既有信任链，
它们不是框架依赖；私钥不得提交、打印或经命令行暴露，口令仅经私有 stdin 交给 signer。
缺私钥时不能生成新签名，既有签名必须经固定公钥验证；换公钥是独立兼容性决策。
四类 updater 资产保持旧 outer-base64 signature 线格式，DMG/Arch 由已签名的 SHA256SUMS 覆盖，
不生成会被 pacman 误认成 OpenPGP 的 `.pkg.tar.zst.sig`。

没有提供 Windows Authenticode 或 Apple Developer ID/公证；macOS ad-hoc codesign 仅满足本地执行结构，
**不是开发者身份签名**。Gatekeeper/SmartScreen、旧客户端实际验签/安装、真实 Win/Mac 烟测都不能标为已通过。
Android keystore/APK 签名独立，workflow 的未签名 APK 不是可公开发布的签名成品。

## 8. 常见问题与边界备忘

- 最新自动回归、真实渲染、MSRV 与本地打包验证记录统一见 [TESTING.md](TESTING.md)，
  待完成的三平台实机与发布门槛统一见 [PLAN-1.0.md](PLAN-1.0.md)。
- 压缩没有变小时，先查 `documentKind`、可行动图片、feature 能力和通知；符号压缩的 JBIG2 可能本来
  就比 G4 更小，core 正确保持原样。目标大小未达标是 best-effort，不保证每份 PDF 都可满足预算。
- 取消 ACK 不等于最终提交已停止；保留缓存限额不等于解析、单图、GPU 或进程总 RSS 的硬上限。
- 文件模式输出通过 `atomic_file::write_stream_checked` 流式写入临时文件并在提交前复查取消，
  失败或未变小时保留旧目标并清理本次临时文件。
