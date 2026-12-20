//! Compatibility copy resolved through the shared catalog's legacy namespace.

use super::super::locale::current;

pub fn text(key: &str) -> String {
    text_in(key, &current())
}

pub fn with(key: &str, values: &[(&str, &str)]) -> String {
    with_in(key, &current(), values)
}

pub fn text_in(key: &str, locale: &str) -> String {
    with_in(key, locale, &[])
}

pub fn with_in(key: &str, locale: &str, values: &[(&str, &str)]) -> String {
    super::super::locale::translate_in(locale, &format!("legacy.{key}"), values)
        .unwrap_or_else(|| key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{text_in, with_in};

    fn assert_labels(labels: &[(&str, &str, &str)]) {
        for &(key, en, zh) in labels {
            assert_eq!(text_in(key, "en"), en, "English key: {key}");
            assert_eq!(text_in(key, "zh-CN"), zh, "Chinese key: {key}");
        }
    }

    fn assert_interpolation(key: &str, values: &[(&str, &str)], en: &str, zh: &str) {
        assert_eq!(with_in(key, "en", values), en, "English key: {key}");
        assert_eq!(with_in(key, "zh-CN", values), zh, "Chinese key: {key}");
    }

    #[test]
    fn original_ui_labels_are_preserved_in_both_locales() {
        assert_labels(&[
            ("header.title", "PDF Compressor", "PDF 压缩器"),
            ("app.alertTitle", "Notice", "提示"),
            ("app.emptySource", "Not selected", "未选择"),
            ("app.preset.conservative", "Conservative", "保守"),
            ("app.preset.balanced", "Balanced", "均衡"),
            ("app.preset.maximum", "Maximum", "最大化"),
            ("app.preset.custom", "Custom", "自定义"),
            (
                "upload.dropTitle",
                "Drop PDF files here",
                "将 PDF 文件拖到这里",
            ),
            ("upload.queueTitle", "File queue", "文件队列"),
            ("queue.status.selected", "Waiting", "等待"),
            ("queue.status.analyzing", "Analyzing", "分析中"),
            ("queue.status.ready", "Ready", "就绪"),
            ("queue.status.compressing", "Compressing", "压缩中"),
            ("queue.status.success", "Done", "完成"),
            ("queue.status.error", "Error", "错误"),
            ("activity.eyebrow", "Activity", "活动"),
            ("activity.liveLabel", "Status", "状态"),
            ("activity.metricSavings", "Saved", "节省"),
            ("activity.startCompression", "Start compression", "开始压缩"),
            ("activity.states.idleTitle", "Waiting for file", "等待文件"),
            (
                "activity.states.readyTitle",
                "Ready to compress",
                "可以压缩",
            ),
            ("settingsView.title", "Settings", "设置"),
            ("appearance.title", "Appearance", "外观"),
            ("settings.eyebrow", "Compression Preset", "压缩参数预设"),
            ("settings.compressionMode", "Compression mode", "压缩模式"),
            ("settings.recommendedShort", "Rec", "推荐"),
            ("settings.quality", "Image quality", "图片质量"),
            ("settings.maxEdge", "Image size cap", "图片尺寸上限"),
            ("settings.colorModeBw", "Black & white (G4)", "黑白（G4）"),
            ("quick.title", "Right-click quick compress", "右键快速压缩"),
            ("quick.params", "Compression parameters", "压缩参数"),
            ("quick.save", "Save quick settings", "保存快速设置"),
            ("theme.label", "Theme", "主题"),
            ("theme.system", "System", "跟随系统"),
            ("theme.light", "Light", "浅色"),
            ("theme.dark", "Dark", "深色"),
            ("locale.label", "Language", "语言"),
            ("locale.en", "English", "English"),
            ("locale.zh-CN", "简体中文", "简体中文"),
            ("password.title", "Password required", "需要密码"),
            ("updater.title", "Software update", "软件更新"),
            ("updater.checkForUpdates", "Check for updates", "检查更新"),
            ("updater.checking", "Checking…", "正在检查…"),
        ]);
    }

    #[test]
    fn original_global_notice_and_toast_keys_are_preserved() {
        assert_labels(&[
            ("quick.savedTitle", "Quick settings saved", "快速设置已保存"),
            (
                "quick.savedBody",
                "Right-click compression now uses these settings.",
                "右键压缩现在使用这组参数。",
            ),
            ("settings.presetSavedTitle", "Preset saved", "预设已保存"),
            (
                "settings.presetSavedBody",
                "The current quality and max-edge settings were saved to this preset.",
                "当前图片质量与最大边长已保存到该预设。",
            ),
            (
                "composable.notices.backendNoteTitle",
                "Processing note",
                "处理提示",
            ),
            (
                "composable.notices.restoreSkippedTitle",
                "Queue restored",
                "队列已恢复",
            ),
            (
                "composable.notices.scanPipelineTitle",
                "Scanned-document mode",
                "扫描件模式",
            ),
            (
                "composable.notices.scanPipelineBody",
                "This file looks scan-heavy, so the scanned-document pipeline (forced image and stream optimization) was used.",
                "该文件以扫描内容为主，已使用扫描件管线（强制开启图片与流优化）。",
            ),
            (
                "composable.errors.backendFallback",
                "The desktop service returned an unknown error.",
                "桌面服务返回了未知错误。",
            ),
            (
                "composable.errors.queueLocked",
                "Files cannot be added while a compression run is in progress.",
                "压缩任务进行期间无法添加文件。",
            ),
            ("updater.failedTitle", "Update check failed", "检查更新失败"),
            (
                "updater.unavailableBody",
                "Updates are not configured for this build.",
                "当前构建未配置更新通道。",
            ),
            ("error.error.cancelled.title", "Cancelled", "已取消"),
        ]);
    }

    #[test]
    fn named_values_and_dotted_backend_keys_use_original_templates() {
        assert_interpolation(
            "updater.upToDateBody",
            &[("version", "1.2.3")],
            "You are running the latest version (1.2.3).",
            "当前已运行最新版本（1.2.3）。",
        );
        assert_interpolation(
            "activity.startCompressionAll",
            &[("count", "3")],
            "Compress all (3)",
            "压缩全部（3）",
        );
        assert_interpolation(
            "activity.report.imagesValue",
            &[("recompressed", "3"), ("skipped", "1")],
            "3 images recompressed, 1 skipped",
            "重压缩 3 张图片，跳过 1 张",
        );
        assert_interpolation(
            "composable.notices.restoreSkippedBody",
            &[("count", "2")],
            "2 file(s) from the last session could not be found and were skipped.",
            "上次会话中的 2 个文件已不存在，已跳过恢复。",
        );
        assert_interpolation(
            "backend.analysis.note.sampledPages.body",
            &[("inspectedPages", "2"), ("pageCount", "10")],
            "Large PDF detected, so detailed page inspection sampled 2 of 10 pages.",
            "检测到大体积 PDF，详细检查抽样了 10 页中的 2 页。",
        );
        assert_interpolation(
            "error.error.missingInput.body",
            &[("path", "/tmp/source.pdf")],
            "The selected file does not exist: /tmp/source.pdf",
            "所选文件不存在：/tmp/source.pdf",
        );
        assert_interpolation("queue.count", &[("count", "2")], "2 item | 2 items", "2 项");
        assert_interpolation(
            "queue.pageCount",
            &[("count", "2")],
            "2 page | 2 pages",
            "2 页",
        );
    }

    #[test]
    fn inserted_detail_is_never_interpolated_again() {
        let values = [
            ("detail", "literal %{version} %{detail} {detail}"),
            ("version", "1.2.3"),
        ];
        assert_interpolation(
            "updater.failedBody",
            &values,
            "The update check did not complete: literal %{version} %{detail} {detail}",
            "更新检查未完成：literal %{version} %{detail} {detail}",
        );
        assert_interpolation(
            "error.error.io.body",
            &values,
            "Filesystem operation failed: literal %{version} %{detail} {detail}",
            "文件系统操作失败：literal %{version} %{detail} {detail}",
        );
        assert_eq!(
            text_in("updater.failedBody", "en"),
            "The update check did not complete: %{detail}"
        );
    }

    #[test]
    fn explicit_locales_and_missing_keys_do_not_escape_the_legacy_namespace() {
        assert_eq!(text_in("header.title", "fr-FR"), "PDF Compressor");
        assert_eq!(text_in("app.title", "en"), "app.title");
        assert_eq!(text_in("upload.title", "zh-CN"), "upload.title");
        assert_eq!(text_in("unknown.key", "en"), "unknown.key");
        assert_eq!(
            with_in("unknown.key", "zh-CN", &[("detail", "ignored")]),
            "unknown.key"
        );
        assert_eq!(text_in("app.preset.maximum", "zh-CN"), "最大化");
        assert_eq!(
            super::super::super::locale::translate_in("zh-CN", "app.maximum", &[]).as_deref(),
            Some("最大压缩")
        );
    }
}
