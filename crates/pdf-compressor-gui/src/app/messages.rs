//! Render structured messages at display time without changing backend payloads.

use std::collections::BTreeMap;

use pdf_core::AppErrorPayload;

use super::{
    job::{JobStatus, ProgressPhase},
    locale::{self, Text},
    notices::{Notice, NoticeContext},
    settings::Preset,
};

pub fn notice_text(notice: &Notice) -> String {
    notice_text_in(notice, &locale::current())
}

pub fn notice_text_in(notice: &Notice, language: &str) -> String {
    let message = message_text_in(&notice.code, &notice.values, &notice.fallback, language);
    match notice.context {
        Some(context) => {
            let wrapper = match context {
                NoticeContext::PresetLoad => Text::PresetLoadFailed,
                NoticeContext::QuickLoad => Text::QuickLoadFailed,
                NoticeContext::QuickSave => Text::QuickSaveFailed,
                NoticeContext::QueueRestore => Text::QueueRestoreError,
                NoticeContext::QueueSave => Text::QueueSaveError,
                NoticeContext::FilePicker => Text::FilePickerError,
                NoticeContext::DirectoryPicker => Text::DirectoryPickerError,
            };
            locale::text_with_in(wrapper, language, &[("error", &message)])
        }
        None => message,
    }
}

pub fn error_text(error: &AppErrorPayload) -> String {
    error_text_in(error, &locale::current())
}

pub fn error_text_in(error: &AppErrorPayload, language: &str) -> String {
    message_text_in(&error.code, &error.values, &error.fallback, language)
}

fn message_text_in(
    code: &str,
    values: &BTreeMap<String, String>,
    fallback: &str,
    language: &str,
) -> String {
    // Only the applied-profile display value is semantic; keep the wire value
    // (and all other parameters, including technical details) unchanged.
    let preset = values
        .get("preset")
        .filter(|_| code == "compress.note.appliedProfile")
        .map(|value| preset_name_text_in(value, language));
    let parameters = values
        .iter()
        .map(|(key, value)| {
            let value = match (key.as_str(), preset.as_deref()) {
                ("preset", Some(preset)) => preset,
                _ => value.as_str(),
            };
            (key.as_str(), value)
        })
        .collect::<Vec<_>>();
    let local = match code {
        "queue:locked" => Some(Text::QueueLocked),
        "queue:restoredMissing" => Some(Text::MissingRestore),
        "preset:saved" => Some(Text::PresetSaved),
        "scan:pipeline" => Some(Text::ScanPipeline),
        "quick:reset" => Some(Text::QuickResetDone),
        "quick:saved" => Some(Text::QuickSaved),
        _ => None,
    };
    if let Some(text) = local {
        return locale::text_with_in(text, language, &parameters);
    }
    locale::translate_in(language, code, &parameters)
        // A fallback is already a message, never another interpolation template.
        .unwrap_or_else(|| if fallback.is_empty() { code } else { fallback }.to_owned())
}

pub fn status_text(status: JobStatus) -> String {
    status_text_in(status, &locale::current())
}

pub fn status_text_in(status: JobStatus, language: &str) -> String {
    let token = match status {
        JobStatus::Selected => "selected",
        JobStatus::Analyzing => "analyzing",
        JobStatus::Ready => "ready",
        JobStatus::Compressing => "compressing",
        JobStatus::Success => "success",
        JobStatus::Error => "error",
    };
    token_text_in("status", token, language)
}

pub fn phase_text(phase: &ProgressPhase) -> String {
    phase_text_in(phase, &locale::current())
}

pub fn phase_text_in(phase: &ProgressPhase, language: &str) -> String {
    token_text_in("phase", phase.as_str(), language)
}

pub fn document_kind_text(kind: &str) -> String {
    document_kind_text_in(kind, &locale::current())
}

pub fn document_kind_text_in(kind: &str, language: &str) -> String {
    let key = match kind {
        "text-native" | "text_native" => "document.text_native",
        "scan-heavy" | "scan_heavy" => "document.scan_heavy",
        "mixed" => "document.mixed",
        _ => return kind.to_owned(),
    };
    locale::translate_in(language, key, &[]).unwrap_or_else(|| kind.to_owned())
}

fn token_text_in(namespace: &str, token: &str, language: &str) -> String {
    locale::translate_in(language, &format!("{namespace}.{token}"), &[])
        .unwrap_or_else(|| token.to_owned())
}

pub fn preset_text(preset: Preset) -> String {
    preset_text_in(preset, &locale::current())
}

pub fn preset_text_in(preset: Preset, language: &str) -> String {
    let text = match preset {
        Preset::Conservative => Text::Conservative,
        Preset::Balanced => Text::Balanced,
        Preset::Maximum => Text::Maximum,
        Preset::Custom => Text::Custom,
    };
    locale::text_in(text, language)
}

pub fn preset_name_text(preset: &str) -> String {
    preset_name_text_in(preset, &locale::current())
}

pub fn preset_name_text_in(preset: &str, language: &str) -> String {
    // Preset::parse defaults unknown inputs to Balanced; do not hide new tokens.
    match preset {
        "conservative" | "balanced" | "maximum" | "custom" => {
            preset_text_in(Preset::parse(preset), language)
        }
        _ => preset.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use pdf_core::{AppError, ERROR_CODES};

    use super::{super::notices::NoticeTone, *};

    fn values(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn error_payloads_render_all_backend_errors_in_both_languages() {
        let errors = [
            AppError::MissingInput("/missing.pdf".into()),
            AppError::InvalidPdfPath("/not-a-pdf.txt".into()),
            AppError::InputTooLarge {
                size_bytes: 3 * 1024 * 1024,
                limit_bytes: 2 * 1024 * 1024,
            },
            AppError::Encrypted,
            AppError::PasswordRequired,
            AppError::WrongPassword,
            AppError::Io(std::io::Error::other("disk detail")),
            AppError::Cancelled("task-42".to_owned()),
            AppError::Config("config detail".to_owned()),
            AppError::Opener("opener detail".to_owned()),
            AppError::PdfBuild("build detail".to_owned()),
        ];
        let expected = [
            (
                "The selected file does not exist: /missing.pdf",
                "所选文件不存在：/missing.pdf",
            ),
            (
                "The selected file is not a PDF: /not-a-pdf.txt",
                "所选文件不是 PDF：/not-a-pdf.txt",
            ),
            (
                "This file is 3.0 MB, which exceeds the 2.0 MB limit for safe processing.",
                "文件大小为 3.0 MB，超过了可安全处理的 2.0 MB 上限。",
            ),
            (
                "This PDF uses DRM encryption with an unsupported security handler; it cannot be processed.",
                "该 PDF 使用了不受支持的安全处理器（DRM 加密），无法处理。",
            ),
            (
                "This PDF needs an open password before it can be processed.",
                "该 PDF 需要输入打开密码才能处理。",
            ),
            (
                "The supplied password did not unlock this PDF.",
                "输入的密码未能解锁该 PDF。",
            ),
            (
                "Filesystem operation failed: disk detail",
                "文件系统操作失败：disk detail",
            ),
            (
                "The active compression task was cancelled.",
                "当前压缩任务已取消。",
            ),
            (
                "Configuration operation failed: config detail",
                "配置操作失败：config detail",
            ),
            (
                "Failed to open the path with the system handler: opener detail",
                "调用系统程序打开路径失败：opener detail",
            ),
            (
                "Failed to build the output PDF: build detail",
                "生成输出 PDF 失败：build detail",
            ),
        ];
        assert_eq!(errors.len(), ERROR_CODES.len());
        for ((error, code), (english, chinese)) in errors.into_iter().zip(ERROR_CODES).zip(expected)
        {
            let payload = AppErrorPayload::from(error);
            let notice = Notice::from(payload.clone());
            assert_eq!(payload.code, code);
            for (language, expected) in [("en", english), ("zh-CN", chinese)] {
                assert_eq!(error_text_in(&payload, language), expected, "{code}");
                assert_eq!(notice_text_in(&notice, language), expected, "{code}");
            }
        }
    }

    #[test]
    fn every_backend_notice_uses_its_stable_catalog_key() {
        let codes = [
            "analysis.note.structureBased",
            "analysis.note.safeOptimization",
            "analysis.note.sampledPages",
            "analysis.warning.textExtractionFallback",
            "analysis.warning.textNative",
            "analysis.warning.largePageCount",
            "analysis.warning.noImages",
            "analysis.note.mixedDocument",
            "analysis.note.smallPdf",
            "analysis.warning.unsupportedImageCodecs",
            "compress.note.streamDedupe",
            "compress.note.resourcesCleaned",
            "compress.note.fontsSubsetted",
            "analysis.note.encryptedUnlocked",
            "compress.note.appliedProfile",
            "compress.note.safeRewrite",
            "compress.note.imageSkipSummary",
            "compress.note.metadataKept",
            "compress.note.imageDedupe",
            "compress.note.targetAttempt",
            "compress.note.targetSizeMet",
            "compress.warning.targetSizeMissed",
            "compress.note.decryptedInput",
            "compress.warning.outputNotSmaller",
            "compress.warning.imageSkipped",
        ];
        let parameters = [
            ("inspectedPages", "12"),
            ("pageCount", "120"),
            ("count", "3"),
            ("savedKb", "42"),
            ("preset", "experimental"),
            ("quality", "60"),
            ("maxImageSizePx", "2400"),
            ("attempt", "2"),
            ("targetKb", "512"),
            ("originalBytes", "1024"),
            ("bestBytes", "2048"),
            ("objectId", "7 0"),
            ("reason", "JPX"),
        ];
        for code in codes {
            let mut notice = Notice::local(code, NoticeTone::Neutral);
            notice.values = values(&parameters);
            notice.fallback = "Untranslated backend fallback".to_owned();
            for language in ["en", "zh-CN"] {
                let expected = locale::translate_in(language, code, &parameters)
                    .unwrap_or_else(|| panic!("missing {language} catalog entry: {code}"));
                let actual = notice_text_in(&notice, language);
                assert_eq!(actual, expected, "{language}: {code}");
                assert!(!actual.contains("%{"), "{language}: {code}: {actual}");
                assert_ne!(actual, notice.fallback);
            }
        }
    }

    #[test]
    fn local_notices_use_text_templates_in_both_languages() {
        for (code, text) in [
            ("queue:locked", Text::QueueLocked),
            ("queue:restoredMissing", Text::MissingRestore),
            ("preset:saved", Text::PresetSaved),
            ("scan:pipeline", Text::ScanPipeline),
            ("quick:reset", Text::QuickResetDone),
            ("quick:saved", Text::QuickSaved),
        ] {
            let mut notice = Notice::local(code, NoticeTone::Neutral);
            notice.values = values(&[("count", "3")]);
            notice.fallback = "Stale locale fallback".to_owned();
            for language in ["en", "zh-CN"] {
                assert_eq!(
                    notice_text_in(&notice, language),
                    locale::text_with_in(text, language, &[("count", "3")]),
                    "{language}: {code}"
                );
            }
        }
        let mut missing = Notice::local("queue:restoredMissing", NoticeTone::Warning);
        missing.values = values(&[("count", "3")]);
        assert_eq!(
            notice_text_in(&missing, "en"),
            "Skipped 3 missing PDF file(s) while restoring the queue."
        );
        assert_eq!(
            notice_text_in(&missing, "zh-CN"),
            "恢复队列时跳过了 3 个不存在的 PDF 文件。"
        );
    }

    #[test]
    fn unknown_messages_keep_literal_fallbacks_or_the_original_code() {
        for code in [
            "future:notice",
            "error.future",
            "analysis.note.future",
            "compress.note.future",
        ] {
            let mut notice = Notice::local(code, NoticeTone::Warning);
            notice.values = values(&[("path", "not substituted"), ("error", "not substituted")]);
            for fallback in ["Raw %{path} %{error}", ""] {
                notice.fallback = fallback.to_owned();
                let payload = AppErrorPayload {
                    code: notice.code.clone(),
                    values: notice.values.clone(),
                    fallback: notice.fallback.clone(),
                };
                let expected = if fallback.is_empty() { code } else { fallback };
                for language in ["en", "zh-CN"] {
                    assert_eq!(notice_text_in(&notice, language), expected);
                    assert_eq!(error_text_in(&payload, language), expected);
                }
            }
        }
        for language in ["en", "zh-CN"] {
            assert_eq!(
                notice_text_in(&Notice::detail("raw %{detail}"), language),
                "raw %{detail}"
            );
        }
    }

    #[test]
    fn known_templates_keep_placeholders_for_missing_parameters() {
        let mut notice = Notice::local("analysis.note.sampledPages", NoticeTone::Neutral);
        notice.values = values(&[("pageCount", "120")]);
        notice.fallback = "Do not replace a known message with its fallback".to_owned();
        assert_eq!(
            notice_text_in(&notice, "en"),
            "Large PDF detected, so detailed page inspection sampled %{inspectedPages} of 120 pages."
        );
        assert_eq!(
            notice_text_in(&notice, "zh-CN"),
            "检测到大体积 PDF，详细检查抽样了 120 页中的 %{inspectedPages} 页。"
        );
        for language in ["en", "zh-CN"] {
            let missing = Notice::local("error.missingInput", NoticeTone::Danger);
            assert!(notice_text_in(&missing, language).contains("%{path}"));
            let missing = Notice::local("queue:restoredMissing", NoticeTone::Warning);
            assert!(notice_text_in(&missing, language).contains("%{count}"));
        }
    }

    #[test]
    fn context_wraps_the_translated_message_once_without_changing_the_payload() {
        let mut payload = AppErrorPayload::from(AppError::Io(std::io::Error::other(
            "disk %{path} %{error} %{detail}",
        )));
        payload
            .values
            .insert("path".to_owned(), "not substituted".to_owned());
        payload
            .values
            .insert("error".to_owned(), "not substituted".to_owned());
        let original = Notice::from(payload.clone());
        for language in ["en", "zh-CN"] {
            let base = error_text_in(&payload, language);
            let expected = match language {
                "en" => "Filesystem operation failed: disk %{path} %{error} %{detail}",
                _ => "文件系统操作失败：disk %{path} %{error} %{detail}",
            };
            assert_eq!(base, expected);
            for (context, text) in [
                (NoticeContext::PresetLoad, Text::PresetLoadFailed),
                (NoticeContext::QuickLoad, Text::QuickLoadFailed),
                (NoticeContext::QuickSave, Text::QuickSaveFailed),
                (NoticeContext::QueueRestore, Text::QueueRestoreError),
                (NoticeContext::QueueSave, Text::QueueSaveError),
                (NoticeContext::FilePicker, Text::FilePickerError),
                (NoticeContext::DirectoryPicker, Text::DirectoryPickerError),
            ] {
                let notice = original.clone().with_context(context);
                let actual = notice_text_in(&notice, language);
                assert_eq!(
                    actual,
                    locale::text_with_in(text, language, &[("error", &base)])
                );
                assert_eq!(actual.matches(&base).count(), 1);
                assert_ne!(actual, base);
                assert_eq!(notice.code, original.code);
                assert_eq!(notice.values, original.values);
                assert_eq!(notice.fallback, original.fallback);
            }
            let raw =
                Notice::detail("raw %{error} %{path}").with_context(NoticeContext::FilePicker);
            let expected = locale::text_with_in(
                Text::FilePickerError,
                language,
                &[("error", "raw %{error} %{path}")],
            );
            assert_eq!(notice_text_in(&raw, language), expected);
        }
    }

    #[test]
    fn applied_profile_localizes_only_known_presets_and_keeps_raw_values() {
        for token in [
            "conservative",
            "balanced",
            "maximum",
            "custom",
            "future-%{quality}",
        ] {
            let mut notice = Notice::local("compress.note.appliedProfile", NoticeTone::Neutral);
            notice.values = values(&[
                ("preset", token),
                ("quality", "60"),
                ("maxImageSizePx", "2400"),
            ]);
            notice.fallback = "Original applied-profile fallback".to_owned();
            for language in ["en", "zh-CN"] {
                let preset = preset_name_text_in(token, language);
                let expected = match language {
                    "en" => format!(
                        "Applied the '{preset}' profile with JPEG quality 60 and max image edge 2400 px."
                    ),
                    _ => format!("已应用“{preset}”预设：JPEG 质量 60，图片最大边长 2400 px。"),
                };
                assert_eq!(notice_text_in(&notice, language), expected);
                assert_eq!(notice.values["preset"], token);
                assert_eq!(notice.fallback, "Original applied-profile fallback");
            }
        }
    }

    #[test]
    fn every_status_phase_document_kind_and_preset_has_bilingual_display_text() {
        for (status, english, chinese) in [
            (JobStatus::Selected, "Waiting", "等待"),
            (JobStatus::Analyzing, "Analyzing", "分析中"),
            (JobStatus::Ready, "Ready", "就绪"),
            (JobStatus::Compressing, "Compressing", "压缩中"),
            (JobStatus::Success, "Done", "完成"),
            (JobStatus::Error, "Error", "错误"),
        ] {
            assert_eq!(status_text_in(status, "en"), english);
            assert_eq!(status_text_in(status, "zh-CN"), chinese);
        }
        for (phase, token, english, chinese) in [
            (ProgressPhase::Queued, "queued", "Queued", "排队中"),
            (ProgressPhase::Analyzing, "analyzing", "Analyzing", "分析中"),
            (
                ProgressPhase::Compressing,
                "compressing",
                "Compressing",
                "压缩中",
            ),
            (ProgressPhase::Writing, "writing", "Writing", "写入中"),
            (ProgressPhase::Done, "done", "Done", "完成"),
            (ProgressPhase::Error, "error", "Error", "错误"),
        ] {
            assert_eq!(phase_text_in(&phase, "en"), english);
            assert_eq!(phase_text_in(&phase, "zh-CN"), chinese);
            assert_eq!(phase.as_str(), token);
        }
        for (token, english, chinese) in [
            ("text-native", "Native text", "原生文本"),
            ("text_native", "Native text", "原生文本"),
            ("mixed", "Mixed document", "混合文档"),
            ("scan-heavy", "Scan-heavy document", "扫描件为主"),
            ("scan_heavy", "Scan-heavy document", "扫描件为主"),
        ] {
            assert_eq!(document_kind_text_in(token, "en"), english);
            assert_eq!(document_kind_text_in(token, "zh-CN"), chinese);
        }
        for (preset, token, english, chinese) in [
            (Preset::Conservative, "conservative", "Conservative", "保守"),
            (Preset::Balanced, "balanced", "Balanced", "均衡"),
            (Preset::Maximum, "maximum", "Maximum", "最大压缩"),
            (Preset::Custom, "custom", "Custom", "自定义"),
        ] {
            assert_eq!(preset_text_in(preset, "en"), english);
            assert_eq!(preset_text_in(preset, "zh-CN"), chinese);
            assert_eq!(preset_name_text_in(token, "en"), english);
            assert_eq!(preset_name_text_in(token, "zh-CN"), chinese);
            assert_eq!(preset.as_str(), token);
        }
    }

    #[test]
    fn unknown_document_and_preset_tokens_are_not_normalized_or_hidden() {
        for language in ["en", "zh-CN"] {
            for token in [
                "",
                "future-kind",
                "scan-heavy-future",
                "TEXT_NATIVE",
                "%{kind}",
            ] {
                assert_eq!(document_kind_text_in(token, language), token);
            }
            for token in ["", "future-preset", "Balanced", " balanced ", "%{preset}"] {
                assert_eq!(preset_name_text_in(token, language), token);
            }
        }
    }
}
