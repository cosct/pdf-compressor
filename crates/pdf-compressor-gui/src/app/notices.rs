use std::collections::BTreeMap;

use pdf_core::{AppError, AppErrorPayload, models::BackendNotice};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeTone {
    Neutral,
    Success,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticeContext {
    PresetLoad,
    QuickLoad,
    QuickSave,
    QueueRestore,
    QueueSave,
    FilePicker,
    DirectoryPicker,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub code: String,
    pub tone: NoticeTone,
    pub values: BTreeMap<String, String>,
    pub fallback: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<NoticeContext>,
}

impl From<BackendNotice> for Notice {
    fn from(notice: BackendNotice) -> Self {
        Self {
            code: notice.code,
            tone: match notice.level.as_str() {
                "success" => NoticeTone::Success,
                "warning" => NoticeTone::Warning,
                "danger" | "error" => NoticeTone::Danger,
                _ => NoticeTone::Neutral,
            },
            values: notice.values,
            fallback: notice.fallback,
            context: None,
        }
    }
}

impl From<AppErrorPayload> for Notice {
    fn from(error: AppErrorPayload) -> Self {
        Self {
            tone: if matches!(
                error.code.as_str(),
                "error.passwordRequired" | "error.wrongPassword"
            ) {
                NoticeTone::Warning
            } else {
                NoticeTone::Danger
            },
            code: error.code,
            values: error.values,
            fallback: error.fallback,
            context: None,
        }
    }
}

impl From<AppError> for Notice {
    fn from(error: AppError) -> Self {
        Self::from(AppErrorPayload::from(error))
    }
}

impl Notice {
    pub fn local(code: impl Into<String>, tone: NoticeTone) -> Self {
        Self {
            code: code.into(),
            tone,
            values: BTreeMap::new(),
            fallback: String::new(),
            context: None,
        }
    }

    pub fn detail(detail: impl Into<String>) -> Self {
        Self {
            fallback: detail.into(),
            ..Self::local("detail", NoticeTone::Danger)
        }
    }

    pub fn with_context(mut self, context: NoticeContext) -> Self {
        self.context = Some(context);
        self
    }

    pub fn is_password_error(&self) -> bool {
        matches!(
            self.code.as_str(),
            "error.passwordRequired" | "error.wrongPassword"
        )
    }

    pub fn is_wrong_password(&self) -> bool {
        self.code == "error.wrongPassword"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_keep_stable_codes_and_password_classification() {
        let required = Notice::from(AppError::PasswordRequired);
        assert_eq!(required.code, "error.passwordRequired");
        assert_eq!(required.tone, NoticeTone::Warning);
        assert!(required.is_password_error());
        assert!(!required.is_wrong_password());
        let wrong = Notice::from(AppError::WrongPassword);
        assert_eq!(wrong.tone, NoticeTone::Warning);
        assert!(wrong.is_password_error() && wrong.is_wrong_password());
        let encrypted = Notice::from(AppError::Encrypted);
        assert_eq!(encrypted.tone, NoticeTone::Danger);
        assert!(!encrypted.is_password_error());
    }

    #[test]
    fn error_conversion_keeps_the_complete_backend_payload() {
        let errors = || {
            [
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
            ]
        };
        let notices = errors().map(Notice::from);
        let payloads = errors().map(AppErrorPayload::from);
        for (notice, payload) in notices.iter().zip(payloads) {
            assert_eq!(notice.code, payload.code);
            assert_eq!(notice.values, payload.values);
            assert_eq!(notice.fallback, payload.fallback);
            assert_eq!(notice.context, None);
            assert_eq!(Notice::from(payload), *notice);
        }
        assert_eq!(notices[0].values["path"], "/missing.pdf");
        assert_eq!(notices[1].values["path"], "/not-a-pdf.txt");
        assert_eq!(notices[2].values["size"], "3.0 MB");
        assert_eq!(notices[2].values["limit"], "2.0 MB");
        assert_eq!(notices[6].values["detail"], "disk detail");
        assert_eq!(notices[7].values["taskId"], "task-42");
        assert_eq!(notices[8].values["detail"], "config detail");
        assert_eq!(notices[9].values["detail"], "opener detail");
        assert_eq!(notices[10].values["detail"], "build detail");
    }

    #[test]
    fn backend_notices_keep_their_payload_and_tone_without_a_context() {
        for (level, tone) in [
            ("success", NoticeTone::Success),
            ("warning", NoticeTone::Warning),
            ("danger", NoticeTone::Danger),
            ("error", NoticeTone::Danger),
            ("info", NoticeTone::Neutral),
            ("future-level", NoticeTone::Neutral),
        ] {
            let notice = Notice::from(BackendNotice {
                code: "analysis.note.sampledPages".to_owned(),
                level: level.to_owned(),
                values: BTreeMap::from([("pageCount".to_owned(), "120".to_owned())]),
                fallback: "Original fallback %{pageCount}".to_owned(),
            });
            assert_eq!(notice.code, "analysis.note.sampledPages");
            assert_eq!(notice.tone, tone);
            assert_eq!(notice.values["pageCount"], "120");
            assert_eq!(notice.fallback, "Original fallback %{pageCount}");
            assert_eq!(notice.context, None);
        }
    }

    #[test]
    fn contexts_preserve_payloads_and_serialize_as_optional_camel_case() {
        let original = Notice::from(AppError::Config("raw %{detail}".to_owned()));
        let legacy = serde_json::to_value(&original).unwrap();
        assert!(legacy.get("context").is_none());
        assert_eq!(serde_json::from_value::<Notice>(legacy).unwrap(), original);

        for (context, name) in [
            (NoticeContext::PresetLoad, "presetLoad"),
            (NoticeContext::QuickLoad, "quickLoad"),
            (NoticeContext::QuickSave, "quickSave"),
            (NoticeContext::QueueRestore, "queueRestore"),
            (NoticeContext::QueueSave, "queueSave"),
            (NoticeContext::FilePicker, "filePicker"),
            (NoticeContext::DirectoryPicker, "directoryPicker"),
        ] {
            let notice = original.clone().with_context(context);
            assert_eq!(notice.code, original.code);
            assert_eq!(notice.tone, original.tone);
            assert_eq!(notice.values, original.values);
            assert_eq!(notice.fallback, original.fallback);
            assert_eq!(notice.context, Some(context));
            let serialized = serde_json::to_value(&notice).unwrap();
            assert_eq!(serialized["context"], name);
            assert_eq!(
                serde_json::from_value::<Notice>(serialized).unwrap(),
                notice
            );
        }
    }

    #[test]
    fn local_and_detail_constructors_do_not_pretranslate_messages() {
        let local = Notice::local("queue:locked", NoticeTone::Warning);
        assert_eq!(local.code, "queue:locked");
        assert_eq!(local.tone, NoticeTone::Warning);
        assert!(local.values.is_empty() && local.fallback.is_empty());
        assert_eq!(local.context, None);

        let detail = Notice::detail("raw %{path}");
        assert_eq!(detail.code, "detail");
        assert_eq!(detail.tone, NoticeTone::Danger);
        assert!(detail.values.is_empty());
        assert_eq!(detail.fallback, "raw %{path}");
        assert_eq!(detail.context, None);
    }
}
