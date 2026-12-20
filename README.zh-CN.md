# PDF 压缩器

[![CI](https://github.com/cosct/pdf-compressor/actions/workflows/ci.yml/badge.svg)](https://github.com/cosct/pdf-compressor/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/cosct/pdf-compressor.svg)](https://github.com/cosct/pdf-compressor/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

[English](README.md) | 简体中文

把 PDF 变小，但**不弄坏它**：文字仍可搜索、复制，图片按质量要求重新编码。PDF 处理在本机完成，不上传文件、不需要账号或网络。

**1.0 桌面端采用原生 GPUI，不使用 WebView，也不保留并行旧桌面壳。** CLI 和 Android 继续共用 Rust 引擎。已公开版本以 [Releases](https://github.com/cosct/pdf-compressor/releases) 为准，草稿不等于已发布。

![保留的视觉基准](docs/screenshots/app-main.png)

上图是原样保留的视觉参考，不是本轮新导出的 GPUI 发布截图。真实渲染证据和已知差异见[测试指南](docs/TESTING.md)。

## 它能做什么

- **只动该动的部分**：分析图片、字体与冗余数据；不把文字和线条转成图片。
- **压缩图片**：JPEG 重编码、降采样、灰度转换；合适的黑白扫描件使用无损 G4。
- **目标大小**：搜索质量/分辨率组合，未达预算时如实提示，不承诺任意文件都能达标。
- **清理赘肉**：合并重复数据、清理未使用资源、子集化支持的嵌入字体。
- **保护原件**：不写更大的输出，不覆盖原文件；带密码文档有明确的会话内处理流程。
- **融入工作流**：原生多文件队列、CLI 批量、Windows/macOS/KDE/GNOME/Nemo 文件管理器集成。
- **完整设置**：暗/浅/系统主题、中/英/系统语言、逐文件参数，以及与 CLI 共用的独立快速配置。

## 安装与构建

| 平台 | 方式 |
| --- | --- |
| Windows | [Releases](https://github.com/cosct/pdf-compressor/releases) 的 `.exe` 安装包，附 CLI 和资源管理器菜单 |
| macOS | Intel / Apple Silicon 通用 `.dmg`，附 CLI 与可选 Finder Quick Action |
| Arch Linux | 相应版本公开后使用 `yay -S pdf-compressor-bin` 或 `yay -S pdf-compressor` |
| 其他 Linux | `.AppImage` 或 `.deb`；AppImage 内含 CLI 入口，但不会自动写入宿主 PATH |
| 源码构建 | Rust **1.100+** 与平台库；`cargo build --release --locked -p pdf-compressor-gui --features jpx,cmyk-cms` |

对应 CLI：`cargo build --release --locked -p pdf-core --bin pdf-compressor-cli --features jpx,cmyk-cms`。
完整安装包：`cargo run --locked -p xtask -- package --target <target> --format all`，平台工具见[开发指南](docs/DEVELOPMENT.md)。不需要安装 npm 依赖。

> **签名与升级**：Minisign 用于兼容更新包认证，不等于 Windows Authenticode 或 Apple Developer ID/公证，操作系统首次启动警告仍可能出现。GPUI 只检查版本并打开固定发布页，**手动或通过包管理器升级，不会自动下载、安装或重启**。原生发布元数据附签名校验和；Android APK 仍独立签名。

## 快速上手

**图形界面**——拖入或选择 PDF，查看分析与推荐预设，然后压缩。标题栏“设置”打开整页设置，“返回”保留队列和后台设置实体。结果保存时不覆盖原件。

**命令行**——

```bash
pdf-compressor-cli analyze input.pdf
pdf-compressor-cli compress input.pdf --preset maximum
pdf-compressor-cli compress input.pdf --target-size 5MB
pdf-compressor-cli quick 扫描件/ --no-notify
pdf-compressor-cli compress - --stdout < input.pdf > small.pdf
```

GUI 与 CLI 共用参数语义。预设、密码、右键集成与常见问题见[用户指南](docs/USER-GUIDE.zh-CN.md)。

### 从旧桌面界面升级

保留产品身份、原更新公钥和随包 CLI 路径；已保存的预设与 quick profile 继续走核心迁移规则。
旧 WebView localStorage 队列**不会自动导入**，请重新添加待处理 PDF，并重新应用尚未保存的逐文件修改。
安装/卸载不得删除用户配置与生成的 PDF。

## 工作原理

PDF 的体积常来自过大的图片、完整字体和冗余编辑数据。引擎优化这些对象，不栅格化文字或页面结构。
图片压缩可能有损；预算、保真与跳过提示描述实际结果，不承诺任意目标大小或硬内存上限。

## 稳定性

从公开 1.0 起，1.x 兼容承诺覆盖：

- `pdf-core` 公共入口、设置/结果与配置迁移助手；
- Android 使用的 FFI 边界；
- CLI 子命令、旗标、退出码与 stdout-PDF/stderr-JSON 流纪律；
- 结构化 `error.*` 错误码及 values，由原生译文测试镜像；
- 预设和快速配置格式及其迁移链。

旧桌面 IPC/TypeScript 绑定不再是 1.x 接口；原生单实例传输是内部实现，不是公开命令 API。
受支持接口的破坏性变更须经至少一个 minor 弃用窗口，并随新的 major 发生。
默认值不冻结：正确性修复可经显式配置迁移与变更说明调整默认行为。

## 文档

| 文档 | 内容 |
| --- | --- |
| [用户指南](docs/USER-GUIDE.zh-CN.md) | 安装、GUI/CLI、右键集成与 FAQ |
| [更新日志](CHANGELOG.md) | 历史版本与当前 1.0 变更 |
| [开发指南](docs/DEVELOPMENT.md) | 原生架构、平台工具与发布链 |
| [测试指南](docs/TESTING.md) | 功能、真实渲染、打包与发布门槛 |
| [1.0 计划](docs/PLAN-1.0.md) | 当前范围与明确未验收项 |

## 参与贡献

欢迎 Issue 与 Pull Request。使用受支持工具链运行 `bash scripts/quality-gate.sh`；真实渲染和平台安装包验收不能由单元测试替代。

## 许可证

[MIT](LICENSE)。原生安装包还携带 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) 所列第三方说明及 GPUI/图标完整许可文本。
