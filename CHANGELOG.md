# 更新日志 / Changelog

本项目的所有显著变更都记录在此文件中。格式参照 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。日期为提交日期。

## [1.0.0] - 2026-12-20

1.0 桌面发行改为 **GPUI 原生版本**，完整退役旧 Tauri/Vue 实现与发布入口；
同时保留 R01–R15 可靠性成果和 Android 原生路线（P0–P6）。桌面/CLI/Android
共用同一引擎。现有 1.0 tag/草稿的历史记录不等于新 GPUI 已公开；当前发布
门槛与实际证据见 `docs/PLAN-1.0.md`、`docs/TESTING.md` 和 `docs/BENCHMARK.md`。

### GPUI 唯一桌面实现与独立发行（2026-12-18）

- 使用官方 GPUI 0.3.0 与 kit/component/base 1.0.0；GUI 最低 Rust 1.100。
  退役 `src-tauri/`、旧 Vue frontend、IPC 绑定及隔离前端预览，保留原视觉截图。
- 保留原两页布局与现有队列、取消、密码、逐文件参数、预设、quick profile、
  中英文、主题和结构化通知；修复原生启动/单实例、macOS 文件与 reopen、
  系统主题变化、恢复前入队及退出持久化。损坏/未来版本 GUI 状态不被默认覆盖。
- 新 `xtask` 直接构建 GUI/CLI，并生成 deb、AppImage、Arch zst、NSIS、universal
  app/dmg，以及旧客户端升级所需单根 `.app.tar.gz`。不使用 Tauri bundler。
  Windows 安装主文件仍为 `app.exe`，不是保留旧程序；CLI 与右键路径兼容。
- 发布工作流默认手动运行仅产 workflow artifacts；显式上传草稿须 tag/source
  一致。单一收尾任务检查完整资产、沿用原公钥并生成/独立验证 Minisign 签名、
  `latest.json` 与签名校验和；缺签名或错误公钥阻断收尾。
- GPUI 更新页只手动检查和打开固定发布页，不下载、安装或重启；移除误导安装
  文案。旧 WebView localStorage 队列不自动迁移，已保存预设与快速配置保持。
- 版本仍以零依赖 `package.json` 为单源，加入 GUI/xtask/Android/双锁（含独立 fuzz 锁）的只读检查。
  原预设 JSON 原样移入核心测试资产，所有原断言保留，不改变引擎算法。
- Windows/macOS 原生安装、旧版本原位升级、OS 签名与 Android 真机门槛仍须
  单独验收，不能以 Linux 包装/无头几何或旧版本截图代替。

### 跨平台复核修复、全套性能优化与架构整理（2026-12-20）

- **跨平台编译与发布阻断修复**：修复 Windows 单实例 `to_ns_name` 借用错、`build.rs` 与 `xtask` 的 `\\?\` verbatim 路径前缀处理、`installer.nsi` 补 `x64.nsh` 与反斜杠归一化、`safe-install.ps1` 闭合花括号/UTF-16LE 升级路径/安全卸载顺序与 `/UPDATE` 覆盖前文件锁等待；macOS 更新归档改名 `PDF.Compressor.app.tar.gz` 避免 GitHub Releases 空格改名导致的 404 与校验失配（内部单根仍保持 `PDF Compressor.app/`），Quick Action 兼容 macOS `/tmp`/`/var` 系统别名；`android.yml` 补全分支与锁触发、`bench.sh` 补 `-p pdf-core`。
- **运行时安全与交互修复**：`preset-user-config.json` 损坏写保护与便携加载；`SessionOutputs` 单次 `canonicalize()` 消除 TOCTOU；macOS 单实例 `bind`/`chmod` 竞态重试；修复删除任务、分析完成与目录选择异步回调的状态同步与锁保护；补齐四 crate 独立 MSRV 门禁（`pdf-core` 1.88、`xtask` 1.88、`pdf-core-ffi` 1.93、`pdf-compressor-gui` 1.100）；AppImage 按架构过滤且不打入宿主 EGL/Vulkan/Wayland 驱动库，Arch 补齐 `provides`/`conflicts` 与 256×256 图标。
- **核心引擎与 GPUI 性能优化**：目标大小搜索改为 `CountingWriter` 零分配测长、下界快检与带保护插值收敛、跨轮持久线程池与缓存联动预算、获胜轮结果零重编码提交，实测 20 页大图 2 MB 目标耗时 **7067 → 4113 ms（-41.8%）**、峰值 RSS **1554 → 1013 MiB（-34.8%）**；常规压缩通过流式原子写、每 worker 复用并在编码前释放 `Resizer` 缓冲、按长度分桶去重、字体空候选早退、Form 记忆化、ICC 文档级缓存等实现全线 **-13%～-34%** 提速且主夹具输出逐字节一致（详见 `docs/BENCHMARK.md`）。GPUI 桌面端移除 100 ms 空转轮询改为事件驱动、队列零拷贝与大队列 `uniform_list` 虚拟滚动、进度节流、Dropzone 防抖与旧 GPU 纹理释放、持久化后台序列化及 2 路并发分析。
- **清理与文档收敛**：移除过时 `spike.rs` 原型与无消费者的 `pdf-core/specta` 特性，将 `view.rs` 单元测试拆出至 `view/view_tests.rs`；删除已退役的历史临时计划/审查文档，将测试与基准事实源收敛至 `docs/TESTING.md` 与 `docs/BENCHMARK.md`。

### 1.0 可靠性收口（2026-10-02）

- 共用临时文件所有权与原子替换；移除目录前缀清理和删除旧文件后重命名回退。压缩在提交前检查取消，目标大小探测阶段不写最终文件。
- 工作线程有界返回结果并同步消费；图片搜索逐项裁剪保留缓存，Android 图片处理串行、保留缓存预算 64 MiB。此预算不等同于进程 RSS 上限。
- 桌面取消等待实际任务结束，取消分析不会继续处理后续项；保留大小写不同的路径；队列存储增加版本和字段规范化，继续读取旧数组格式；预设读改写按调用顺序串行执行。
- Android 修复分析阶段密码重试、协程取消和旧任务覆盖新状态；密码输入不进入 saved state。SAF 读写放到 IO 线程、按设备堆限制输入、写入失败清理本次 URI；批量工作逐项依赖，补齐 dataSync 前台服务权限。
- Android 原生库按 variant 构建并验证双 ABI，缺少 NDK/库构建失败；新增 Kotlin 回归测试和 APK 原生载荷检查。Release 校验和任务显式指定 GitHub 仓库。
- 1.0 开发与发布验收分别跟踪于 `docs/PLAN-1.0.md`；版本号将在发布门槛满足后提升。

### 性能与内存基准（2026-10-18）

- 新增 `scripts/bench.sh` 一键基准（`scripts/bench/{corpus,run}.py` +
  `crates/pdf-core/examples/cancel_latency.rs`）：真实 release CLI 管道
  模式的耗时与峰值 RSS（/proc VmHWM 采样），主语料冷/热 p50/p95、
  唯一页缩放（1–80 页）、目标大小、双文件并发、取消时延探针；
  `scripts/bench/baseline.json` 为基线，`--check` 按 10% 相对回归
  触发人工复核。方法与基线见 `docs/BENCHMARK.md`，发布门槛第 3 项
  据此勾选。

### 评审核验跟进（2026-10-05）

- 旧计划 `docs/PLAN-1.0-2026-09-20.md` 补入库（PLAN-1.0.md 的链接不再
  悬空）；安卓分享缓存每次清空再写（不再无界累积）；对话框 "OK" 改用
  框架本地化字符串；重写前提已失效的原子写测试为现行所有权语义
  （legacy pid 临时名按普通用户文件对待），同步 quick_profile 注释与
  PLAN-0.11.0 的 guard 描述（标注已被 atomic_file.rs 取代）。

### 发布工程修复（2026-11-16）

- 修复 release 流水线：tauri CLI 不接受 `--locked` 参数，v0.11.0 的 tag
  因此在三平台构建即失败、未产出 Release（该版本未发布，其变更随本版本
  一并交付）；锁文件一致性改由构建前的 `cargo metadata --locked` 预检
  保证。
- 修复安卓 CI：ubuntu-26.04 runner 镜像（2026-11 滚动）默认 JDK 25，
  Gradle 8.14 无法在其上运行（报错为裸版本串 "25.0.5"）；工作流显式
  `actions/setup-java` 钉 JDK 17。
- 修复随包 CLI 未进安装包载荷：tauri 的 resources map 形式不存在尾斜杠
  目录语义，`"binaries/pdf-compressor-cli": "binaries/"` 自 0.7.0 起实际
  把 CLI 复制成了名为 `binaries` 的单个文件（NSIS/deb/dmg/appimage 均
  受影响，桌面右键菜单指向不存在的路径；Arch 走裸二进制工件不受影响）。
  改用数组形式保留完整相对路径，并为 NSIS 之外补 deb 载荷冒烟校验。

安卓原生版起步（docs/PLAN-android.md 的 P0-P2 首刀 + P3 MVP 单文件流；
引擎复用与移动端能力已接入，后续可靠性修复见上节）。

### 新增

- **`crates/pdf-core-ffi`**：UniFFI 移动包装 crate（`uniffi =0.32.1` 钉版）。
  `analyze`/`compress`/`compress_to_target` 阻塞入口 + `FfiCancelHandle` +
  `FfiProgress` 回调 + 512 MiB 移动输入预检 + `%PDF-` 头嗅探；
  `preset_defaults()` 直读 Rust 预设表；错误 11 码折叠为 8 变体
  `FfiError`（Io/Opener/Config 壳层码并入 `Engine{detail}`）。宿主钉子
  19 条：DTO parity、错误映射全覆盖、进度顺序、取消（前置/中途）、
  直通语义、预设表镜像、strings.xml 闭集 parity（en/zh 键集一致）。
- **引擎字节分析入口 `analyze_pdf_bytes_with_progress`**：路径版的分析
  孪生（0.9.0 压缩双入口合并的对称补全，供 ffi/管道场景）；行为 parity
  由引擎测试钉死。`CompressionPreset`（预设表事实源）转为公共导出。
- **flate2 后端可选化**：pdf-core 的 zlib-ng 声明移入默认特性
  `flate2-zlib-ng`。桌面/CLI/工作区构建特性解析与此前逐位一致；ffi-only
  构建图（`cargo ndk`、`cargo test -p pdf-core-ffi`）回落到 lopdf 自带的
  miniz_oxide 纯 Rust 后端——安卓交叉编译零 cmake/NDK toolchain 配置。
- **绑定纪律**：`scripts/gen-android-bindings.sh`（库模式生成 Kotlin，
  入库至 `android/app/src/main/uniffi/`；`--check` 为 CI freshness 门禁）
  与 `scripts/build-android-libs.sh`（cargo-ndk → jniLibs，产物 gitignore）。
- **`android/` 工程骨架**：Gradle KTS + Compose BOM + Material3，
  minSdk 26 / targetSdk 36；SAF 选档 → 分析 → 压缩（进度/取消/密码重试）
  → 保存/分享的单文件链路；中英 strings.xml；按 variant 挂 Rust 交叉
  构建（缺少工具链/原生库明确失败）；`sync-version` 纳入 ffi crate 与
  `versionName`。
- **MVP 单文件流（Phase 3）**：预设面板（Auto 跟随引擎推荐 + 三预设
  chip + 图片质量滑杆与边长上限简化面板，参数直读 `preset_defaults()`）；
  分享走 FileProvider（`cache/shared/` + content:// 授权）；设置持久化
  （预设选择、主题、语言）经 DataStore，主题经 appcompat DayNight、语言
  经 `AppCompatDelegate.setApplicationLocales` 落地，密码仍只存会话内存；
  流程状态收进 `CompressViewModel`——旋转与主题/语言切换的 Activity
  重建不再丢失选档/进度/结果。
- **批量队列与后台压缩（Phase 4）**：SAF 多选入队，一文件一
  `OneTimeWorkRequest`，`beginUniqueWork + APPEND_OR_REPLACE` 串成顺序链，
  前台服务通知进度（API 33+ 运行时权限，拒绝仅不显示）；输出目录经
  `ACTION_OPEN_DOCUMENT_TREE` 选一次并持久化授权，重名由
  DocumentsProvider 去重（`(1)` 后缀）、写一半无临时文件残留（与桌面
  原子写同纪律）；单项失败折叠为 success 载荷带错误文案——不连坐
  取消后续项；加密 PDF 在队列里标错（密码绝不落盘，交互重试留给
  单文件流）；条目名称/顺序存 `QueueMetaStore`（WorkInfo 不暴露
  inputData），随 WorkManager DB 同步清理；`CompressViewModel` 时代
  的主界面分单文件/批量两 tab。
- **桌面对齐（Phase 5）**：目标大小搜索（不限制/2/5/10 MB chip →
  `compress_to_target`，预设参数作搜索起点，未达预算经 notices 如实
  展示）；分析详情展开（文件大小、扫描置信度、图片覆盖率、推荐参数、
  notices——顺带钉死引擎 0–100 量纲，并本地化此前硬编码英文的分析行）；
  最近文件（persistable URI + DataStore，cap 10，冷启动可直开，失效
  条目首开即删）；`ACTION_SEND` 收 PDF 分享（singleTask + `onNewIntent`，
  瞬时授权即读即弃、不入最近列表）；结果页补「选择其他 PDF」回 Idle
  的回路。
- **发布工程（Phase 6）**：CI `android.yml`（ffi 宿主测试、UniFFI 绑定
  freshness、双 ABI `assembleDebug` + `lintDebug`）；release.yml 的
  verify-version 纳入 ffi crate、`versionName` 与 Cargo.lock，新增
  `build-android-artifacts` 产未签名 release APK（签名留本地，直发
  命令见 DEVELOPMENT.md）；R8 keep 规则钉住 JNA/UniFFI 桥（minified
  release 经模拟器全链路压缩验证）；lint 豁免生成码 NewApi（运行时
  `Class.forName` 探测 + JNA 回退）；F-Droid 元数据草稿入库；用户
  指南补安卓节。

### 修复

- **`build-android-libs.sh --release`**：cargo-ndk 4.x 的 `--release`
  必须放在 `build` 子命令之后——此前 release 交叉构建路径从未实际
  运行（只有 debug 被验证），P6 首次跑 `assembleRelease` 时暴露。
- **CI 与供应链**：macOS/Windows 引擎腿补装 poppler（rereview 保真
  门禁恢复）；全部脚本补执行位；rustls 0.23.46、source-map-js 1.2.2
  修新披露公告；zip 解包公告按有论证例外放行（Windows NSIS 解包
  路径 + 更新包 minisign 验签前置）。

### 验收状态

- 已验证（x86_64 模拟器，API 33）：`cargo ndk` 双 ABI 交叉构建、
  `./gradlew assembleDebug` 端到端、SAF 选档 → 分析 → 压缩 → SAF 保存
  （文件落盘核对）与分享 sheet 带载荷、深浅色/中英文切换与冷启动持久化、
  旋转/重建状态保留；批量队列 3 文件顺序压缩落盘、入队后 force-stop
  冷启动由 WorkManager 重试续跑完成（P4 的进程恢复钉子）、输出重名
  `(1)` 去重、清空已完成与元数据同步；目标 2 MB 搜索 13 MB → 2.0 MB
  达标（Q39，notices 展示）、分析详情数值、ACTION_SEND 冷/热启动
  收分享、最近文件记录与直开。
- 仍待：arm64 真机走查（S3 的另一半）与 30 MB 级扫描件内存峰值记录
  （Phase 3 验收钉子）；Doze 退避走查（P4 电耗钉子）。

## [0.11.0] - 2026-09-20

审查收口专项（docs/PLAN-0.11.0.md）+ 1.0 前置清单（docs/PLAN-1.0.md §3）：
两轮独立全面审查、逐项核验（41 条论断 38 条属实、6 条亲手复现）后的
完整收口——输入健壮性、功能正确性、前端契约、发布链断言与接口冻结前
的最后收窄。

### 破坏性变更 / 行为变更

- **错误码 `error.image` 从 taxonomy 移除**（12 → 11 码）：该变体在生产
  代码中无任何构造点（解码失败一律走 `error.pdfBuild` + 逐图 skip 通知），
  前端 locale 键已同步删除。匹配该码的消费者（若有）需迁移。
- **CLI quick 模式部分失败改为非零退出**：此前只要有任一文件成功即
  exit 0，脚本与 CI 无从感知部分失败；现在 `files_failed > 0` 一律
  exit 1（成功文件照常产出，失败清单见 JSON 摘要）。shell 循环里依赖
  「部分失败继续跑」的脚本不受影响——循环本身不检查退出码；检查退出码
  的调用方会开始收到失败信号（这正是修复目的）。

### 安全 / 健壮性

- 恶意 PDF 不再能触发进程崩溃或失控内存：零/负宽度图片、字体子集化
  65536-CID 溢出两条可复现 panic 修复；全部解压入口加上限（loader
  512 MiB——仅作用于加载期解码的对象/xref 流；各消费点按声明几何或固定
  预算）；像素总量预算 100 MP 收口 CCITT/JBIG2/raw/JPEG；JPEG 解码前
  校验字典与码流 SOF 维度一致；畸形 `/Filter` 判为不可解码。
- worker panic 全路径隔离（catch_unwind → 逐图 skip / 任务级错误），
  进程不再因单个畸形对象退出。
- 输出写盘改原子写（create_new 临时文件 + fsync + rename），ENOSPC/kill
  不再留下截断或同名覆盖风险；写前最后一次取消检查。
- 快速模式配置与预设配置写入器对齐同一原子写纪律（create_new + pid
  后缀临时文件，不再截断同名 `.tmp` 或已植入的同名符号链接）。
- 桌面壳并发竞态收口："Open with" 路径分发的 ready 标志与待发队列收进
  同一把锁（交错不再可能把 PDF 遗留在已清空的队列）；重复 task_id
  注册压缩任务改为显式报错（此前静默顶掉前一任务的取消标志，且任一
  任务先结束会误删另一任务的取消入口）。

### 修复

- 目标大小搜索三连：quality 报告回落到编码器域（≤100，原报 255）；管道
  模式账目如实（outputWasSmaller/savedBytes 与实发字节一致，原报
  smaller:false/saved:0）；紧预算不再钉死质量地板（200 KB 用例利用率
  41% → 97%，quality 15 → 46）。
- 前端：取消后立即重启/分析排空中双击的竞态；含空格的 PDF 密码不再被
  trim 破坏；密码弹窗 dismiss 后新失败重开；预设显式 `jpeg` 不再被静默
  改写为 `ccitt-g4`；配置版本单源化（v3）；队列恢复先写回设置再分析。
- 前端补丁：主视图预设条色彩模式回读按 grayscale 优先判定的规则修正
  （G4 默认 + 彩色任务不再误标「黑白」，与快速面板同规则，附回归测试）；
  队列恢复的**第一个**任务此前仍以草稿设置请求分析（预估基线错误），
  现随入队携带恢复设置；快速面板/浏览器兜底残留的 `version: 3` 字面量
  并入 `CONFIG_VERSION` 单源。
- 桌面壳：冷启动 "Open with" argv 缓存重放（macOS Opened 事件同接入）；
  splash 10 秒兜底；DRM 加密文档区分 `error.encryptedPdf`（不再误报
  密码错误）；**分析可取消**——`analyze_pdf` 注册任务表并新增 `task_id`
  参数（IPC 签名变更，赶在 1.0 冻结前），取消按钮在大型文档扫描期间
  生效，被取消的分析静默回到选中态而非报错。

### 发布链 / 工程化

- 发布前置版本一致性断言（tag ↔ package.json ↔ 双 crate manifest ↔
  Cargo.lock 双包 ↔ CHANGELOG 段落）；Release 附 SHA256SUMS；README 双语明示
  未签名状态。
- capability 收窄：`core:default` 拆为实际使用的 app/event/webview/window
  最小集（去掉 path/image/resources/menu/tray 五个未用权限）；三个真阻塞
  命令（配置保存的 fsync、文件管理器揭示的 D-Bus 等待、路径存在性探测）
  改 async + `spawn_blocking` 移出主线程。
- Windows 右键菜单图标指向修正（`app.exe`）；NSIS 载荷冒烟检查随发布跑。
- 发布链自检修复（上述防线此前从未跑通过）：NSIS 冒烟步骤的产物路径
  （根 `target/`，非 `src-tauri/target/`）与 7z 开关拼写；SHA256SUMS 改为
  等待 Arch zst 上传后独立产出（消除与 arch-package 并行导致的随机缺项）；
  AUR 推送的目录授权提前到 `makepkg --verifysource` 之前（修复必然的
  EACCES）；Arch zst 实际装入 THIRD-PARTY-NOTICES.md（与 license 声明
  一致）；`sync-version` 同步 Cargo.lock（verify-version 的报错指引不再
  指向修不好的命令）；rust-cache 工作区目录修正（编译缓存恢复命中）。
- AUR 渲染加占位值断言与 `makepkg --verifysource`；dispatch 输入改环境
  变量传递（消除 run: 注入面）。
- CI：action 全部钉提交 SHA；`permissions: contents: read` + 超时；引擎
  测试矩阵加 Windows/macOS；独立 audit 工作流（周调度，覆盖 fuzz 独立
  锁）；绑定新鲜度 `git diff --exit-code` 门禁；preset-defaults.json 改
  `include_str!` 真镜像；新增 bytes 管线 fuzz target；pdf-core `specta`
  feature 补 `derive` 依赖（此前被工作区内 tauri-specta 掩盖、单独编译
  必失败）并纳入 CI 可选 feature 测试腿。
- PKGBUILD.source 补 cmake 依赖；修正文档中"默认构建纯 Rust/无需 cmake"
  的错误表述；THIRD-PARTY-NOTICES.md 入库并随包分发，AUR license 字段
  同步。

### 调查定论（2026-09-20，PLAN-1.0 §3.2）

- **CMYK APP14 极性**：双夹具经 poppler 26.08 与引擎逐象素比对定论——
  zune 与渲染器同在解码内反转 Adobe 标记的 CMYK 流，引擎现状正确、
  Photoshop 产出不会被反色；矛盾注释改写，双夹具与像素级钉子入库
  （`adobe_app14_cmyk_polarity_matches_poppler`）。
- **变异全量 campaign**：pdf-core 引擎零漏杀；38 个漏杀全在壳层既有
  盲区，顺带暴露并修复冷启动 argv 双 skip 真 bug（首份 PDF 被吞），
  `argv_pdf_paths` 补纯函数测试；其余入 1.x 测试债（mutation-log.md）。
- **jpx-indexed.jp2**：查明为单分量码流 + PDF 侧 /Indexed 结构，
  确定性再生配方落地并替换资产，夹具不再有无溯源孤本。
- 修复：冷启动 "Open with" 首份 PDF 被吞（args_os 预跳过与 helper 自带
  skip(1) 叠加）。

### 已知受控风险

- vendored OpenJPEG 2.5.3 携带 CVE-2025-54874（openjpeg-sys 上游无修复
  版本，追踪条件见 DEVELOPMENT.md 依赖健康节）。

## [0.10.0] - 2026-09-16

主题：**转码质量收口 + 1.0 清障**（开发文档 §8 0.10.0 计划）。

### 变更

- **近双级图片默认 G4（0.7.1 转码质量遗留收口）**：`BilevelCodec` 默认从 `jpeg` 翻转为 `ccitt-g4`——近黑白图片（文字扫描件）默认走 **CCITT G4 无损重编码**而非 JPEG 有损重编码。0.7.1 实测的 JBIG2 转码 ≈18.6dB 损失根因即默认 JPEG 在锐利文字边缘的振铃；翻转后：G4 赢过原图时无损转码（灰度 JPEG 扫描件、CCITT/JBIG2 输入），赢不过时（符号压缩的 JBIG2 文本页）按"必须压赢"规则**原样保留**——默认路径不再劣化任何双级内容。`--bilevel jpeg` 与 GUI 编码选择保留为显式退出。**语义解耦（随翻转）**：双级路由只作用于**无色平面**——彩色照片（含带彩色印章的近黑白文档）一律保持 JPEG 与原色，仅显式灰度请求才折叠颜色（此前 `--bilevel g4` 隐式折叠全部彩色的行为随之消失，等效路径为 `--grayscale`）；CMYK 转换的隐式开启条件同步收窄为仅灰度请求（feature-off 构建对 CMYK 的"宁可不压不偏色"拒绝因此覆盖所有非灰度姿态）
- **双级分类与缩放解耦 + 搜索轮 memo**：近双级判定（midtone ≤ 5%）移到**缩放之前**——分类不应依赖本次运行缩放多狠（重采样的致密文字产生抗锯齿中灰，会在小上限下把双级扫描翻转去 JPEG 出口）；目标大小搜索把判定结果 memo 进 `ImageSearchCache`（缓存平面在首轮塌缩后已是重采样态，逐轮重判会中途漂移）。搜索轮里 G4 无质量旋钮、预算压力靠**边长塌缩**化解且出口粘滞（不再回退 JPEG）；G4 赢不了原件时（符号压缩 JBIG2）原件按 not-smaller 规则保留，强制预算下落到 G4@塌缩边（实测 729px、PSNR ≈17.6dB，损失纯为降采样、无振铃）
- **声明灰度的解码器上采样折回**：流字典声明 `DeviceGray`（或 ICC N=1）时，解码器把灰度上采样成 RGB 的伪影折回亮度平面（对真灰度内容无损）——灰度 DCT 扫描件因此能被 G4 路由（此前 image crate 解码任何 JPEG 都回 RGB8，灰度 JPEG 扫描永远到不了双级出口），重写流也正确声明 `DeviceGray` 而非此前的 `DeviceRGB`（3 通道膨胀顺带消除）
- **小流跳过策略的 G4 豁免**：CCITT/JBIG2 输入（解码必为双级）在 G4 编解码下豁免"小流跳过"——其重编码无损且通常显著更小，"不太可能明显缩小"的理由不适用；分析器 `image_is_actionable` 镜像同步
- **配置迁移 v2→v3**（照 0.8.0 CMYK 翻转模式）：≤0.9 的 GUI 会把当时的默认 `bilevelCodec: "jpeg"` 物化进 preset-user-config.json / quick-profile.json——v2 文件的 `Some("jpeg")` 读取时重置为缺省（新默认生效），`Some("ccitt-g4")` 为主动选择保留；v3 起写入的是真实选择、永不迁移。前端版本常量、quick 面板写入、GUI 预设默认表（`preset-defaults.json` 三档 → `ccitt-g4`）同步升 v3

### 新增

- **1.0 兼容性补钉（P1）**：错误码 taxonomy 双侧钉死——引擎 `error_code_taxonomy_is_a_pinned_closed_set`（12 个 `error.*` 码逐一断言 + values 键集为线格式契约）与前端 `locales.spec.ts` 的闭集镜像（locale 键与引擎码一一对应，防止任一侧漂移）；GUI 队列 restore 补 pre-0.8 legacy 形态综合测试（缺全部新字段的持久化条目恢复后所有新字段回填当前默认，无 undefined/NaN 泄漏）。面→测试映射与 0.x 行为变化台账见开发文档 §8 P1
- **双级语义钉子测试**：`jbig2_scan_stays_untouched_by_default`（默认路径原样保留符号压缩 JBIG2，字节恒等 + poppler 渲染 PSNR 无穷）、`color_planes_stay_jpeg_under_the_g4_default`（彩色平面在 G4 默认下保持 JPEG 与 DeviceRGB——解耦钉）、`explicit_jpeg_bilevel_codec_opts_out_of_g4`（显式退出钉）、`tight_target_budget_keeps_the_lossless_g4_exit`（紧预算粘滞钉）；既有 jbig2 强制转码门禁翻断言为 G4@塌缩边（≈17.6dB，损失纯降采样）；预设默认表镜像与灰度夹具构造器（`encode_gray_jpeg`/`build_gray_pdf_bytes`）补齐

### 维护

- **lopdf 0.44 → 0.45**（#25，取代 dependabot #18）：上游 0.45.0 的解析健壮性加固（xref 流条目数按解码长度限界、startxref 解析失败时重建交叉引用表、xref 子段对象号限界等）与 writer 修复（gapped object numbering 的 xref 段修正）；fuzz 目录的直接依赖与独立 lockfile 一并统一到 0.45 消除双版本。本地全门禁回归（引擎 158/183 + CLI 19 + e2e 11 + 壳 10，含 poppler 渲染保真与多 ObjStm 往返）无回归；**线性化写出上游仍无**，暂缓结论不变
- **CI actions 对齐与前端小版本清账**（a16e9a7）：checkout v7（9 处）、setup-node v7、download-artifact v8——消除 release 运行日志里的 Node 20 弃用告警；vue 3.5.42、@types/node 26.5、happy-dom 20.14、vite-plus 0.3.1。**vite-plus 升级须把 catalog 的 `vite` 别名（vite-plus-core）同步到 0.3.1**：dependabot PR #22 只升一半导致 vue-tsc 崩溃（`Debug Failure: parameter should have errors`，Frontend CI 复现），别名同步后三件套全绿
- **criterion 0.5 → 0.8**（#26，取代 dependabot #20）：bench-only；`criterion::black_box` 自 0.6 弃用，两个 bench 迁移到 `std::hint::black_box`，零警告
- **TypeScript 7 暂缓（评估结论，dependabot #10 保持开放）**：vue-tsc 3.3.11 无法驱动 TS 7.0.2——原生移植版不导出 vue-tsc 所 resolve 的 tsc 内部路径（`ERR_PACKAGE_PATH_NOT_EXPORTED`），`vue-tsc -b` 直接失败；待 vue-tsc 适配后随 #10 再评估。vp check 的 tsgolint 腿只覆盖 .ts 的 type-aware lint、不含 .vue 完整诊断，不能替代 vue-tsc

### 验收

- 引擎 164 项（默认）/ 189 项（`jpx,cmyk-cms`）+ CLI 19 项单元 + e2e 11 项（2GiB 探针 `--ignored`）+ 桌面壳 12 项 + 前端 67 项测试通过；workspace 与可选特性 Clippy `-D warnings` 通过；前端 lint/type-check 与构建通过
- 双级语义实测锚点：默认路径下符号压缩 JBIG2 原样保留（流字节恒等 + poppler 渲染 PSNR 无穷）；强制 32KiB 预算下 G4@729px（PSNR ≈17.6dB，损失纯为降采样、无 JPEG 振铃，对照 0.9.0 同预算 JPEG@546 的 ≈18.6dB 振铃主导）；彩色平面解耦与显式 jpeg 退出各有钉子
- 迁移测试双侧：preset-user-config 与 quick-profile 的 v2 `Some("jpeg")` 重置 / `Some("ccitt-g4")` 保留 / v3 真实退出永不被迁移；v1 文件链式迁移到 v3
- 1.0 兼容性盘点缺口清零：错误码 taxonomy 双侧钉死（引擎闭集 + 前端 locale 镜像）、pre-0.8 队列 restore 综合容错、面→测试映射与 0.x 行为变化台账入开发文档 §8
- 安全随行：rustls 0.23.43 → 0.23.45（RUSTSEC-2026-0285，2026-09-14 披露）；lopdf 0.45 与 criterion 0.8 升级回归记录见维护节

## [0.9.0] - 2026-09-10

主题：**工程深水区 + 诚实性**——合并重复路径、钉死进程契约、让界面如实反映构建能力与用户设置（开发文档 §8 路线）。

### 变更

- **预设参数单一事实源（诚实性 P1 主项）**：此前三套默认并存且互不一致——GUI 主面板（质量 72/60/46、上限 84/68/52% 按文档最大图边自适应）、右键 quick 兜底（质量 82/72/58、100/80/60% × 3200px）、CLI/引擎默认（质量 82/72/58、绝对 2400/1800/1400px），同名档位在不同入口实际行为不同。现预设表收进引擎（`CompressionPreset`：质量 72/60/46、上限 84/68/52%、conservative 保留元数据、maximum 默认子集化字体），上限语义统一为"**文档最大图边的百分比**"（保留 GUI 自适应设计；无图或尺寸不可读时回退 3200px 参考边）；GUI/quick/CLI 三入口的有效参数一致。**CLI/quick 行为变化**：`--preset` 各档质量下调（82/72/58 → 72/60/46），上限从绝对像素改为按文档自适应（大图保留更多像素、小图压得更紧），`--max-edge` 保持绝对像素覆盖不变
- **GUI 压缩请求改发百分比**：前端不再本地换算 `maxImageSizePx` 后发送，改发 `maxImageSizePercent`，由引擎加载文档后按其自身最大图边解析（`resolve_max_image_size_px`）——参考边不再依赖可能过期的分析缓存；`appliedProfile` 通知报告解析后的绝对值。quick profile 自 0.9.0 存储百分比形式（旧档案的像素值仍被读取，百分比存在时优先）

### 新增

- **CLI 进程级 e2e 契约测试（P0 先行，重构安全网）**：新增 `crates/pdf-core/tests/cli_e2e.rs`，经真进程钉死只有真进程才能验证的契约——stdout 纯 PDF / stderr JSON 摘要、成功与失败退出码、管道破裂（SIGPIPE→EPIPE）按 JSON 错误失败退出、stdin 限量读取超限报 `error.inputTooLarge`（2GiB 探针默认 ignored）、quick 目录递归与去重、旗标互斥与缺值报错；测试经 `XDG_CONFIG_HOME` 隔离 quick profile、以字面量程序名 + PATH 注入钉住 cargo 构建产物
- **管道模式 `--target-size`（诚实性 P1，解除 0.8.0 拒绝组合）**：字节入口获得目标大小搜索——`compress_pdf_bytes_to_target_size` 与文件路径共用同一二分搜索核心（`run_target_size_search`），探测轮全程内存化（序列化即测量，无探测文件落盘），压不赢原始输入时直通语义与单程管道一致；CLI `compress - --stdout --target-size 5MB` 组合解除并回归测试
- **双入口合并（P0 主项）**：`compress_pdf_with_progress` 与 `compress_pdf_bytes_with_progress` 的加载/密码与加密分类/优化/进度编排重复收进单一核心 `compress_document`，以输入源（文件/字节）与输出策略（写文件/直通字节）参数化；输出名占用守卫与"不写更大输出 vs 直通"语义全部留在策略内，两入口对外签名与语义零变化
- **`build_features` 命令（诚实性）**：后端暴露构建能力（`cmykCms`/`jpx`/`ccitt`/`subsetFonts`，specta 随 bindings 再生）；GUI 设置面板对 feature-off 构建的 CMYK 开关给出如实提示（"此构建不含色彩转换组件，CMYK 图片将保持原样"），受众为源码自建用户（官方安装包全特性）
- **分析器设置感知（诚实性）**：`analyze_pdf_with_progress` 增加可选设置上下文——预估按调用方实际开关计算（关掉 CMYK 转换时印刷色图片不再计入可压缩字节、百分比上限按文档解析、调用方预设驱动比率），替换 0.8.0 的"按默认姿态"文档化假设；GUI 分析携带任务当前设置
- `scripts/mutants-diff.sh`：封装 `git diff 基线 + cargo mutants --in-diff`，漏杀治理按需本地执行

### 维护

- CI 全部 workflow 的 `actions/checkout@v4` → `@v5`（Node 20 弃用告警）；AUR 双包策略复审定夺为**保留双包**（源码包服务 AUR 社区偏好、aur-publish 工作流已覆盖双模板、边际成本极低），同步修正 tauri-project-structure 技能模板的"源码包已弃用"过时表述

### 验收

- e2e 11 项（+1 项 2GiB 探针 `--ignored` 本地验证）全绿；引擎 158 项（默认）/ 183 项（`jpx,cmyk-cms`）+ CLI 19 项单元 + 桌面壳 10 项测试通过；workspace 与可选特性 Clippy `-D warnings` 通过；前端 65 项测试、lint/type-check 与构建通过
- 新增钉死契约：引擎预设表与 `preset-defaults.json` 逐值一致（`preset_table_is_the_single_source_of_truth`）、`percent_to_px` 与 GUI 公式逐点一致、percent 上限按文档边解析的端到端断言（2000px→1400 / 800px→500，经 `appliedProfile` 通知可见）、字节管道目标搜索（met/missed 恰一、输出恒为合法 PDF、`<stdout>` 路径）
- 保真类既有测试（PSNR/逐像素/近黑白门控）统一改为显式绝对上限（`no_downscale`），与 percent 语义的缩放解耦；预设质量地板按新表重测（conservative ≈27.4 / balanced ≈24.7 / maximum ≈22.5 dB，地板留 ~2dB 余量）

## [0.8.0] - 2026-09-07

### 变更

- **CMYK 转换默认开启（0.7.0 路线 P0 收口，"翻转条件"兑现）**：release/AUR 产物已稳定携带 `cmyk-cms` 真转换一个版本（0.7.x），`cmyk_conversion` 默认翻转为**开**——GUI 三预设（`preset-defaults.json` 显式携带）、遗留预设回落、`normalizeSettings` 的 0.7.x 队列矫正、quick profile 回落链全部同步；CLI 新增 `--no-convert-cmyk` 退出旗标（`--convert-cmyk` 保留幂等，两者并给时退出优先）。feature-off（源码默认）构建按既定原则**拒绝彩色转换而非朴素转换**（宁可不压不偏色）：`converts_cmyk()` 只放行灰度/G4 亮度坍缩意图（朴素减色公式仅作其输入），CMYK 图保持原样、跳过原因指明需以 `cmyk-cms` 特性重建；分析器预估按构建镜像新默认（cms 构建把声明 CMYK 计为可压缩，feature-off 构建维持排除，宁低勿高）
- **存量配置 v1→v2 迁移（随上项）**：0.7.x 的 GUI/CLI 把 `cmykConversion: false`（当时的默认态）显式持久化进 preset-user-config.json / quick-profile.json——读取时对 v1 配置把 `Some(false)` 重置为缺省（新默认生效），`Some(true)` 视为主动开启保留；0.8.0+ 写入的 `Some(false)` 是真实退出，v2 配置永不迁移。前端版本常量与 quick profile 写入同步升至 v2，避免新写的退出被误迁移

### 新增

- **CLI 管道模式（stdin/stdout，0.7.0 路线 P3 落地）**：`pdf-compressor-cli compress - --stdout [OPTIONS] < in.pdf > out.pdf`——PDF 字节写 stdout、JSON 摘要走 stderr（stdout 保持纯 PDF 流）；压不赢原文件时**直通原始字节**（下游管道永不断流，退出码仍 0），与 `--output-dir`/`--target-size` 互斥并有明确报错；写出失败（管道关闭等）按失败退出。stdin 经 `Take(MAX_INPUT_BYTES + 1)` 限量读取——超限流在缓冲完整内容之前即以 `InputTooLarge` 拒绝（与文件路径同款的友好预检，`MAX_INPUT_BYTES` 公开为引擎契约）。引擎新增 `compress_pdf_bytes_with_progress` 字节入口：`load_document_mem` 与文件路径共用同一密码/加密错误分类、同一优化管线与进度回调，写出路径共享的通知与计数组装抽为 `serialize_and_count`（文件路径与字节路径报告保持一致），"不写更大输出"在管道里语义化为"直通原始字节"；入口按值接收输入、直通时原缓冲归还（峰值内存 2× 输入而非 3×，`BytesCompressionOutcome` 携带结果字节与标准响应）
- **quick 目录递归（同 P3）**：目录参数递归收集 `.pdf`（扩展名不分大小写），跳过符号链接目录（`file_type` 不跟随，遍历不可能成环），逐目录排序保证确定性；空参数与"目录里没有 PDF"分别明确报错

### 验收

- CMYK 门控双特性测试矩阵：设置默认值/显式退出、灰度/G4 隐式意图 × cms/feature-off 构建全组合钉断言（新增 `converts_cmyk_is_refused_without_cms_support`、`cmyk_with_partial_range_decode_stays_untouched`；三个彩色转码测试改为 cms 门控；"默认跳过"类测试改钉显式退出）。poppler 渲染保真门禁（≥25dB，实测 ≈54.6dB）继续通过
- 存量配置迁移测试：v1 的 `Some(false)` 重置为缺省 / `Some(true)` 保留 / v2 的真实退出永不被迁移（preset-user-config 与 quick-profile 双侧，含无版本号文件的 serde 缺省路径）
- 字节管道集成测试：压缩胜出（回报尺寸与字节一致、节省字节数/百分比精确到浮点、文本存活）、直通（字节恒等 + 标准警告通知 + 零节省字段）、加密分类（缺密码/空密码/错密码——空密码按缺密码分类钉死 `load_document_mem` 的过滤）
- CLI 16 项单元测试（新增：cmyk 旗标解析优先级、目录递归展开、符号链接防环）；引擎 147 项（默认）/ 172 项（`jpx,cmyk-cms`）+ 桌面壳 10 项测试通过；workspace 与可选特性 Clippy `-D warnings` 通过；前端 65 项测试与构建通过；WIP 改动文件 rustfmt 清零（HEAD 基线本就干净）
- `cargo mutants --in-diff` 定向验证（diff 内高危函数 40 个变异体，与外部审查漏杀清单同口径）：初跑 34 杀 + 2 超时计杀 + 3 不可行 + **1 漏**——`save_and_build_response_with_renumber` 的 `original_size_bytes > 0` 守卫（u64 上 `>=` 恒真）；补零字节原始输入契约测试后复验该函数 16 个变异体 **15 杀 + 1 不可行，0 漏**
- 手工冒烟：367KB 噪声夹具经管道模式压至 75KB（摘要/字节分流正确）；quick 目录递归命中嵌套 `.PDF`；互斥旗标报错路径逐一验证

## [0.7.1] - 2026-09-07

### 修复（2026-09-07 二次外部审查，6 项引擎 P1 + 3 项交付 P2）

- **[P1] 共享资源清理遗漏继承页面与嵌套 Form**：页面树继承的 `/Resources`（spec 7.7.2）此前完全不登记使用——第一页显式引用、第二页继承同一资源对象时，清理只看第一页的使用集，删除第二页字体导致整段文字消失；不安全页面的保护扫描也只看一层 Form，内部 Form 共享的资源对象未受保护。现按 `/Parent` 链解析有效资源（继承页计为完整使用者，失败同样否决整组清理），保护扫描递归嵌套 Form；新增"ExtGState 携带 `/Font` 项"保守探测（gs 按对象引用直接选字体，`Tf`/`Do` 遍历不可见，此类资源字典保持原样）。独立 Poppler 渲染验收：继承资源与嵌套 Form 两场景深色像素 490→0 / 426→0 的丢失归零
- **[P1] 带 `/Decode` 的 CMYK JPEG 严重偏色**：JPEG 路径绕过了 CMYK `/Decode` 保护（仅 raw 路径有），新 CMYK 解码路径也不应用 PDF 的 Decode 映射，且 8 元素数组被继承到 3 通道 RGB 输出再次错误施加。现 `/Decode` 统一在解码阶段归一化——CMYK 在样本转换前应用逐通道映射（翻转不与 CMS 变换交换律，必须在原始样本上做），灰度/RGB 在解码后折叠进平面，重建流一律剥除 `/Decode`；奇数长度、部分区间、通道数不匹配等无法归一化的形状保持跳过。实测带 `[1 0 1 0 1 0 1 0]` 的 Adobe YCCK JPEG 压缩前后 RGB PSNR 6.59dB → ≥25dB
- **[P1] JPX 转码忽略 Indexed 调色板**：单组件索引被直接当灰度——合法的 `/ColorSpace [/Indexed /DeviceRGB …]` 全红调色板图压缩后变成灰度图。现 PDF 色彩空间解析传入 JPX 解码器，Indexed 声明下单组件按索引经查找表展开（基空间 1/3/4 通道分别灰度/RGB/CMYK 转换），组件数不符或索引超 8 位保守跳过；其余声明维持码流权威语义
- **[P1] 字体子集化遗漏 ExtGState 字体选择**：`/GS1 gs` 可经 `/ExtGState /Font [fontRef size]` 直接按对象引用更换当前字体（PDF 8.4.5），q/Q 已跟踪但 gs 未跟踪——gs 选回 Type0 后的字形漏收（D 映射为 `.notdef` 缺字）。现 gs 的 Font 项并入同一字体状态机（与 q/Q 栈交互一致），名字无法解析、Font 项畸形或指向 Type3 时保守放弃子集化
- **[P1] 软蒙版 `/Matte` 预混色被二次混合**：重建 SMask 只写灰度采样，`/Matte` 丢失且读取无反预混步骤——已预混色的图片再次与背景混合（白 Matte、50% alpha 下 `[128,255,128]` → `[192,255,192]` 明显变浅）。重建尚无反预混能力，带 Matte 的整图保守跳过（原图保持）
- **[P2] 标准位置 JBIG2Globals 被拒**：标准写法 `/DecodeParms << /JBIG2Globals N 0 R >>` 被"拒绝一切 DecodeParms"的门禁挡掉，globals 又只从字典顶层寻找——支持范围内的扫描图整图跳过。现门禁接受仅含 JBIG2Globals（流引用）的 DecodeParms，准备阶段从标准位置解析（顶层作为非标准回退保留），globals 字节按对象 ID 共享解压
- **[P2] 渲染门禁把渲染失败吞成通过**：保真测试把渲染器非零退出当"工具不可用"跳过（4 处调用点同病）。其一后果：JBIG2 渲染比对因期望文件名拼写错误（`….-1.png`）从未真正执行，22dB 阈值从未被度量（实测 ≈18.6dB）。现严格区分"未安装"（跳过并提示）与"已运行但失败"（携带 stderr 判失败），CI 显式安装 poppler-utils，修正文件名后阈值按实测钉在 17dB（提升留给转码质量专项）；本地 `pnpm gate` 补齐 CI 已有的 `jpx,cmyk-cms` 测试腿
- **[P2] Arch 包补齐 Nautilus/Nemo 右键脚本**：0.7.0 的 zst 安装清单遗漏 `packaging/nautilus/compress-*.sh`（旧源码包含此路径，用户指南仍承诺随包提供）。现补齐 `/usr/share/pdf-compressor/nautilus/`，并在打包脚本内置必需文件清单校验（缺项即失败）
- **[P2] AUR 更新早于 Release 公开**：tag 工作流创建草稿 Release 后即推 AUR，而 `-bin` 包的匿名资产下载 URL 在草稿态 404——AUR 用户先看到装不上的新版本。AUR 推送移入独立工作流（`aur-publish.yml`），`release.published` 后触发，推送前匿名验证资产可下载与校验和

### 新增

- **AUR 源码包恢复维护**：`pdf-compressor`（源码包）与 `pdf-compressor-bin`（二进制包）由 `aur-publish.yml` 在 Release 发布后一同更新——源码包从 tag 压缩包构建（cargo + pnpm，jpx/cmyk-cms 特性与 release 一致），两包文件布局相同、互相 provides/conflicts，模板 `packaging/archlinux/PKGBUILD.source`

### 验收

- 二次审查 7 个复现场景全部转绿并固化为 `rereview_*` 回归测试（含 jpx-indexed.jp2 / jbig2-globals+page 夹具）；上轮 8 个 `review_*` 场景继续通过
- 引擎 162 项（`jpx,cmyk-cms` 特性）/ 140 项（默认）+ CLI 12 项测试通过；workspace 与可选特性 Clippy `-D warnings` 通过；前端 64 项测试与构建通过

## [0.7.0] - 2026-09-06

### 新增


- **CMYK→RGB 真转换（0.6.0 路线 P0 落地，feature `cmyk-cms`）**：开启 `cmyk_conversion` 后的转换不再用朴素减色公式，而是与主流渲染器逐字节对齐——带 ICC profile 的图片（ICC N=4）经 Little CMS（vendored lcms2 静态编译，同 jpx 模式 feature 门控、默认关）按**嵌入 profile** 转换，且与 poppler 为同一文件构建的 transform 完全同构（Relative Colorimetric + 黑点补偿 → 内建 sRGB）；无 profile 的 CMYK（DeviceCMYK / 4 分量 JPX / CMYK 基 Indexed / 无效 profile）走 poppler 与 PDFium 共用的 xpdf SWOP 16 项矩阵（含其精确舍入）。DCT 路径经 zune-jpeg 取原始 4 分量平面再转换（跳过解码器内置的朴素折叠），Adobe YCCK 按 libjpeg 语义还原（极性经 poppler 26.08 实证钉死）。**验收**：CGATS TR 001（CC0）嵌入的 raw 与 Adobe YCCK DCT 双夹具上，压缩前后 poppler 渲染 PSNR 实测 ≈54.6dB（门槛 ≥25dB；0.6.0 朴素基线 ≈7.6dB），渲染比对门禁进 CI 可选特性腿；`cmyk_conversion` 默认仍为关（源码默认构建的朴素路径未达标，翻转评估见开发文档路线 §8），桌面 release 包与 AUR 包启用该 feature
- **Arch Linux 安装包进入 Release 产物**：release 流程现直接产出 `pdf-compressor_<版本>_amd64.pkg.tar.zst`，随 deb/AppImage/NSIS/dmg 一同挂到 GitHub Release——CI 在 archlinux:base-devel 容器里复用 ubuntu 构建的原始二进制，跑与本地 `pnpm run tauri:arch` 完全相同的免编译 makepkg 管线（`scripts/build-arch-bundle.sh`），不重编译、与 bundle 目标零漂移
- **AUR 自动发布**：打 `v*` tag 后 CI 自动把 PKGBUILD（含 Release zst 的真实 sha256）与再生成的 `.SRCINFO` 推送到 AUR；需在仓库 secret 配置 `AUR_SSH_PRIVATE_KEY`（公钥注册到 AUR 账号），未配置时跳过推送、其余产物照常发布

### 变更

- **JPX 边缘补全（0.6.0 路线 P2 落地）**：`/SMask` 为 DCT 或 JPX 编码的图片此前整图跳过，现复用主解码器解码蒙版后正常重写（重建蒙版为 flate 灰度平面，`/Decode [1 0]` 归一化照旧）；JPX 子采样分量（per-component dx/dy > 1，如 4:2:0 色度）此前拒绝解码，现双线性上采样到全网格后转码——poppler 本就拒绝渲染这类码流，色彩按 JPEG 2000 规范语义处理（SYCC 声明 + 三分量 → BT.601 逆变换，其余保持平面语义），非子采样路径行为不变。夹具 `assets/jpx-sub420.{jp2,j2k}`（4:2:0 中性色度，上采样+SYCC 后 RGB≡luma 为精确锚点）
- **fuzz 强化**：pipeline 模糊目标开启 `cmyk_conversion` 并以 `cmyk-cms` 特性构建——任意 ICC profile 字节随变异 PDF 进入 vendored lcms2 解析器（与 jpx 的 C 面同等级暴露）
- 4 分量 JPX 的 CMYK 转换随 chokepoint 切换（cms 构建下为 SWOP 矩阵，朴素构型行为不变）
- **AUR 分发从源码包切换为二进制包**：包名 `pdf-compressor` → `pdf-compressor-bin`（声明 `provides`/`conflicts` 旧名，安装即替换），安装不再需要 Rust/Node 工具链与全量编译；原源码包停止更新
- 适配 clippy 1.98 新 lint（`chunks_exact` → `as_chunks` 等）；修复 MSRV CI 作业在 src-tauri 缺 `frontend/dist` 占位时的构建失败

## [0.6.0] - 2026-09-06

### 修复（2026-09 外部审查，8 项）

- **[P1] 共享 Form 资源误删**：两个 Form 共享 `/Resources` 对象时清理互相删除对方字体，两段文字消失——使用集改为按资源字典归宿归并（共享对象取并集后一次清理），未被遍历页引用的 Form 共享资源加入否决
- **[P1] CCITT G4 输出黑白反转**：引擎输出的 G4 位流在渲染器（poppler 实测）下白底扫描件变黑底白字。根因是 fax crate 的 Color 标签与 T.4 码表绑定交叉（编/解码两侧对称互反，往返测试自洽掩盖了问题）。统一修正极性矩阵（G4 编码翻转喂色、G4 transitions 解码翻转极性、G3 路径按码表直读），新增 tiffcp 参考位流逐像素比对 + 独立渲染门禁；CCITT 输入携带 `/Decode` 数组保持跳过
- **[P1] 透明蒙版 `/Decode` 丢弃**：`/Decode [1 0]` 的 SMask 透明度左右反转——读取时归一化采样值（重建蒙版无 Decode 语义不变），非单位/反转之外的映射安全跳过
- **[P1] 同名并发导出互相覆盖**：`exists()` 检查存在竞态，两个目录的 report.pdf 同时导出只剩一个结果——输出名改为 `create_new` 原子占用 + 占位守卫（失败/取消清理零字节占位）
- **[P1] 队列满时取消永久阻塞**：调度线程阻塞在满通道的 `send()`，取消后线程池不返回——投递改 `try_send` 轮询并响应取消
- **[P1] 字体子集化漏收 q/Q 恢复的字体**：图形状态栈未跟踪，`q…Q` 内临时换字后恢复的 Type0 字体字形漏收（缺字）——收集器维护字体状态栈
- **[P2] 4 位 Indexed 奇数宽行错位**：行末填充半字节被当像素，后续行逐行偏移——按行宽逐行解包
- **[P2] 错误密码后 GUI 无法重试**：分析入口把 WrongPassword 包装成 PdfBuild，密码重试入口失联——密码/加密类错误原样透传

### 新增

- **JBIG2（T.88）输入解码**：扫描文本页的最后一个输入编解码盲区。`hayro-jbig2`（纯 Rust、Apache-2.0 OR MIT、T.88 全量、hayro PDF 渲染器同源）接入，无 feature 门控、默认构建即含。`/JBIG2Globals` 共享符号字典在准备阶段预解析、随流携带到 worker；形状门禁照 CCITT/JPX 模式收口；解码平面（本地 push-based sink 直组灰度）自动落 G4/JPEG 出口。夹具为 conformance 语料的真实 A4 扫描页（`scripts/make-jbig2-fixture.sh` 再生），poppler 渲染门禁做保真锚点；无收益转码（符号压缩的 JBIG2 常比 G4 更小）被"不写更大输出"规则正确拒绝。输出侧编码维持许可门禁结论（G4 仍是唯一双级出口）
- **CMYK 转换开关（`cmyk_conversion`，默认关）**：实测朴素减色公式与渲染器 CMS 解释存在 ≈7.6dB 系统偏差（质量档不敏感，见 0.7.0 调研）后，CMYK 图片默认回到保持原样的保守行为；开关（GUI 设置卡 / CLI `--convert-cmyk` / quick 档案 / 预设档案）显式开启转换；**灰度/G4 请求隐式开启**（彩色→灰度折叠本身即有损意图，偏差远小）；统一 gate 拦截 ICC N=4 / DeviceCMYK / CMYK 基 Indexed / CMYK JPEG / 4 分量 JPX 全部路径；分析器预估按默认设置镜像（宁低勿高）。0.7.0 将以 lcms2 真转换达标（验收 ≥25dB）后评估翻转默认值
- **JPX（JPEG 2000）输入解码**（feature `jpx`，默认关闭以保持默认构建纯 Rust；桌面 release 安装包与 AUR 包开启）：PDF 内嵌的 JPEG 2000 图片（J2K 裸码流与 JP2 容器两种形态）现可解码转码为 JPEG/G4 压缩；1/3/4 分量分别按灰度/RGB/CMYK 处理。实现经 `jpeg2k`（OpenJPEG 安全封装）——vendored OpenJPEG 用 `cc` 静态编译链接，**无需 cmake、无需在安装包携带运行时动态库**，三平台打包风险由此消除（2026-09 spike 结论）。unsafe C 面配专职 fuzz target（`cargo +nightly fuzz run jpx`，CI 45s 冒烟）；形状门禁照 CCITT 模式在 `stream_filter_info` 收口，分析器预估自动跟随
- **2GiB 输入上限的友好提示**：专用错误码 `error.inputTooLarge`（GUI 双语文案就位），携带人性化体积（如 "2.1 GB"）而非原始字节数
- **内存护栏**：目标大小搜索的缓存预算核算扩展到 alpha/G4 产物（原先只算彩色平面），超限两级淘汰；多图大文档搜索的进程内存峰值测试护栏（Linux，实测 ≈390MB / 上限 2GB）；worker 池按编解码真实内存占用估算并发数（JPX 19 字节/像素、CMYK 7 字节/像素）
- **CFF 字体子集化**：Type0→CIDFontType0（CFF 轮廓，现代 PDF 内嵌字体主流）现可裁剪——FontFile3 的 `/CIDFontType0C`、误标 `/Type1C` 与 `/OpenType` 包装输入均支持。内容流 CID 零改写：subsetter 输出的恒等 charset 经"尾部追加 format-0 charset + 改 Top DICT 偏移"桥接回原 CID；`/W` 保持不动。含最小 CFF 解析器（`pdf/cff.rs`，fail-closed）、poppler 渲染比对门禁（工具缺失时跳过）、fuzz 目标开启字体路径。TrueType（CIDFontType2）子集化行为不变
- 字体子集化 CFF/Type1C 路线调研结论：现有依赖 typst `subsetter` 0.2 即支持 CFF 轮廓并转 CID 键控，无需新依赖、无许可障碍（详见开发文档备忘录；本次据此实现）

### 变更

- **CMYK 默认行为回退**：0.6.0 开发中途引入的 CMYK→RGB 自动转换改为默认关闭（实测偏色后回退到 0.5 的保守行为），需显式开启 `cmyk_conversion`（灰度/G4 模式不受影响，照常转换）
- 分析器"不支持的编解码"通知文案更新（JBIG2/CCITT/JPX 的可解码形状不再点名；JBIG2 已支持解码）
- 质量门禁基线解码器覆盖 JPX 输入流（`PDF_COMPRESSOR_QUALITY_CORPUS` 语料中的 JPEG 2000 文件纳入 PSNR 基线）
- 测试新增 JPX 集成路径：J2K/JP2 转码一致性（逐字节）、双级 JPX 转 G4、字典不一致与 flate 混合链保持原样、目标大小搜索覆盖；夹具码流 committed 于 `crates/pdf-core/assets/`（`scripts/make-jpx-fixtures.sh` 再生）

## [0.5.0] - 2026-09-05

### 新增

- **带打开密码的 PDF 支持**：GUI、CLI（`--password`）与引擎三个入口都可传入打开密码；未给密码与密码错误分别以明确的错误提示区分（`error.passwordRequired` / `error.wrongPassword`），GUI 在任务失败时弹出密码重试对话框（密码仅存于会话内存，绝不写入持久化队列）
- **CCITT Group 3 输入解码**：老传真/旧扫描仪产的一维 G3（K=0）PDF 图片现可转码压缩（PDF 默认的无 EOL 形态与带 EOL 的 TIFF 风格均支持，含逐行字节对齐）；二维 G3（K>0）仍保持跳过不破坏
- **目标大小模式的逐图质量分配**：搜索轮内按图片内容细节分层调整质量（平坦图降低、细节图提高），在同等体积预算下获得更好的观感；普通压缩模式行为不变
- **质量回归门禁**：PSNR 逐预设下限与单调性测试；`PDF_COMPRESSOR_QUALITY_CORPUS` 环境变量指向真实 PDF 目录时可运行基线快照回归（体积比 +5% 或 PSNR −1dB 告警）
- **大纲/书签保留专项测试**：嵌套书签夹具钉死常规压缩与目标大小搜索两条路径的书签完整性
- **三平台文件管理器右键集成**：
  - GNOME Nautilus / Nemo：Scripts 菜单（5 个动作 + 安装脚本）
  - Windows：NSIS 安装器自动注册资源管理器 PDF 子菜单（安装时写入、卸载时清理）
  - macOS：Finder Quick Action（安装脚本将 CLI 路径烘焙进服务）
  - headless CLI 随 Windows/macOS 桌面安装包一同分发
- **应用内更新检查**：设置页"软件更新"卡片（手动检查、确认后下载安装、重启）；Tauri updater 插件 + 签名公钥内置，私钥经 `TAURI_SIGNING_PRIVATE_KEY` 环境变量注入发布流程

### 修复

- 修复 G3 解码在数据流恰好结束于最后一行时因码表先行位不足而误判失败的问题（解码前在副本尾部补零）

## [0.4.0] - 2026-08-30

### 新增

- **目标大小模式升级为一等压缩模式**：与预设并列出现在主视图、设置页与右键配置中；搜索引擎改为全量程二分（起点为文档原始最大边长，预设值仅作提示不作上限），预算富余时优先提升质量
- **预设体系贯通**：主视图快捷选择、设置页全参数编辑（含自定义预设）、右键快速压缩跟随预设配置；预设持久化为 `preset-user-config.json`
- **独立设置视图**：外观（主题/语言）、压缩参数预设、右键快速压缩参数分卡片管理
- quick 模式配置档案（`quick-profile.json`）：GUI 编辑、headless CLI 读取

### 变更

- 侧栏与设置页布局重构
- 升级 `@tauri-apps/api` 2.11 与 `plugin-dialog` 2.7；`sync-version` 同步全部 workspace crate 版本

### 修复

- GUI 安装包启用 `custom-protocol` 内嵌前端资源，脱离 dev server 可用

## [0.3.0] - 2026-08-28

### 新增

- **CCITT Group 4 黑白编码出口**：近双色调图片无损转 G4（较 JPEG 大幅缩小）；GUI 色彩模式三态（彩色/灰度/黑白 G4）、CLI `--bilevel g4`；扫描件专用压缩管线接入 GUI（scan-heavy 文档自动路由）
- **字体子集化**（opt-in）：内嵌 Type0/CIDFontType2 TrueType 字体裁剪为实际使用的字形，内容流零改写（`/CIDToGIDMap` 桥接，`/W` 数组保持原样）
- **通用流去重**：字节级相同的图片、内容流、字体程序、Form XObject 无损合并，入边引用改写、不留 stub 对象
- **未引用资源清理**：内容树可证明未引用的 `/Font`、`/XObject` 资源条目移除（保守失败策略）
- **ICC / Indexed 色彩空间支持**：ICC 灰度/RGB 与索引调色板图片可安全重编码，重建时保留 ICC profile 引用
- **后台右键压缩模式**（`quick` 子命令）：Dolphin ServiceMenu 五个动作，桌面通知汇报结果
- **加密安全护栏**：owner-only 密码文档自动解锁并明文输出（附通知）；需要真实密码的文档在入口处拒绝，绝不产出损坏文件
- 压缩结果报告、单文件压缩、会话队列恢复（含缺失文件预检）
- JBIG2 许可证门禁评估结论：生态候选均有 GPL/AGPL 传染风险，暂不引入（详见开发文档）

### 变更

- **目标大小搜索改为内存探测**：文档只准备一次，解码位图跨轮缓存，探测全程不落盘
- 灰度重编码（RGB→Luma）作为一等设置
- JPEG 编码器切换为 `jpeg-encoder`（SIMD，实测约 3 倍提速，输出更小）
- MSRV 提升至 1.88（引擎），升级 jpeg-encoder 0.7

## [0.2.0] - 2026-04-16

### 新增

- Fluent Design 风格 UI 与桌面工作流（多文件队列、逐文件设置、进度与取消）
- 类型化 IPC（tauri-specta 生成 TypeScript 绑定）
- AUR 打包与 Linux 安装文档

### 变更

- 引擎抽取为独立 crate（`pdf-core`），CLI、基准与模糊测试共享同一引擎
- 压缩引擎优化与模块拆分

## [0.1.0] - 2026-03-23

### 新增

- 首个版本：纯 Rust 分析引擎（文本/扫描件分类、预估与预设推荐）、选择性压缩管线（JPEG 重编码 + 下采样）、Tauri 桌面壳

[未发布]: https://github.com/cosct/pdf-compressor/compare/v0.11.0...HEAD
[0.11.0]: https://github.com/cosct/pdf-compressor/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/cosct/pdf-compressor/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/cosct/pdf-compressor/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/cosct/pdf-compressor/compare/v0.7.1...v0.8.0
[0.7.1]: https://github.com/cosct/pdf-compressor/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/cosct/pdf-compressor/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/cosct/pdf-compressor/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/cosct/pdf-compressor/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/cosct/pdf-compressor/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/cosct/pdf-compressor/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/cosct/pdf-compressor/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/cosct/pdf-compressor/releases/tag/v0.1.0
