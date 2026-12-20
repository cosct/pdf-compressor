//! Typed keys over the embedded YAML catalogs. The app and gpui-component
//! share rust-i18n's runtime locale; stored preferences remain independent.

use super::prefs::LocalePreference;

macro_rules! texts {
    ($($name:ident => $key:literal),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Text {
            $($name,)*
        }

        impl Text {
            pub fn key(self) -> &'static str {
                match self {
                    $(Self::$name => $key,)*
                }
            }

            #[cfg(test)]
            const ALL: &'static [Self] = &[$(Self::$name,)*];
        }
    };
}

texts! {
    Title => "app.title",
    AddPdfs => "app.add_pdfs",
    CompressSelected => "app.compress_selected",
    CompressPending => "app.compress_pending",
    Cancel => "app.cancel",
    Conservative => "app.conservative",
    Balanced => "app.balanced",
    Maximum => "app.maximum",
    Custom => "app.custom",
    ApplyToAll => "app.apply_to_all",
    SavePresetDefaults => "app.save_preset_defaults",
    PresetSaved => "app.preset_saved",
    ChooseFolder => "app.choose_folder",
    OutputDirectory => "app.output_directory",
    TargetMb => "app.target_mb",
    ApplyDirectory => "app.apply_directory",
    ApplyTarget => "app.apply_target",
    Quality => "app.quality",
    MaxEdge => "app.max_edge",
    SizeDecrease => "app.size_decrease",
    SizeIncrease => "app.size_increase",
    Images => "app.images",
    Streams => "app.streams",
    StripMetadata => "app.strip_metadata",
    Grayscale => "app.grayscale",
    BilevelCodec => "app.bilevel_codec",
    BilevelG4 => "app.bilevel_g4",
    BilevelJpeg => "app.bilevel_jpeg",
    SubsetFonts => "app.subset_fonts",
    Cmyk => "app.cmyk",
    SystemTheme => "app.system_theme",
    Light => "app.light",
    Dark => "app.dark",
    SystemLanguage => "app.system_language",
    English => "app.english",
    Chinese => "app.chinese",
    PdfPassword => "app.pdf_password",
    RetryAnalysis => "app.retry_analysis",
    Dismiss => "app.dismiss",
    Remove => "app.remove",
    OpenOutput => "app.open_output",
    RevealOutput => "app.reveal_output",
    AddFilesHint => "app.add_files_hint",
    ReadyToAnalyze => "app.ready_to_analyze",
    CompressionFinished => "app.compression_finished",
    NoSmallerOutput => "app.no_smaller_output",
    SavedPercent => "app.saved_percent",
    AnalyzeSummary => "app.analyze_summary",
    AnalysisEstimate => "app.analysis_estimate",
    AnalysisSignals => "app.analysis_signals",
    CompressionSummary => "app.compression_summary",
    Progress => "app.progress",
    QueueLocked => "app.queue_locked",
    FilePickerError => "app.file_picker_error",
    DirectoryPickerError => "app.directory_picker_error",
    QueueRestoreError => "app.queue_restore_error",
    QueueSaveError => "app.queue_save_error",
    MissingRestore => "app.missing_restore",
    ScanPipeline => "app.scan_pipeline",
    SettingsRecommended => "app.settings_recommended",
    OnlySessionOutputs => "app.only_session_outputs",
    PresetLoadError => "app.preset_load_error",
    PresetLoadFailed => "app.preset_load_failed",
    QuickSettings => "app.quick_settings",
    BackToQueue => "app.back_to_queue",
    QuickDescription => "app.quick_description",
    QuickMode => "app.quick_mode",
    QuickTarget => "app.quick_target",
    QuickColorMode => "app.quick_color_mode",
    QuickColor => "app.quick_color",
    QuickGray => "app.quick_gray",
    QuickBlackWhite => "app.quick_black_white",
    QuickFollowsPresets => "app.quick_follows_presets",
    QuickNote => "app.quick_note",
    QuickSave => "app.quick_save",
    QuickSaving => "app.quick_saving",
    QuickSaved => "app.quick_saved",
    QuickReset => "app.quick_reset",
    QuickResetDone => "app.quick_reset_done",
    QuickLoading => "app.quick_loading",
    QuickReload => "app.quick_reload",
    QuickLoadFailed => "app.quick_load_failed",
    QuickSaveFailed => "app.quick_save_failed",
    QuickTargetInvalid => "app.quick_target_invalid",
    Updates => "update.title",
    UpdateCurrentVersion => "update.current_version",
    UpdateCheck => "update.check",
    UpdateChecking => "update.checking",
    UpdateIdle => "update.idle",
    UpdateCurrent => "update.current",
    UpdateAvailable => "update.available",
    UpdateReleases => "update.releases",
    UpdateUnsupported => "update.unsupported",
    UpdateBoundary => "update.boundary",
    UpdateNotes => "update.notes",
    UpdateNotesTruncated => "update.notes_truncated",
    UpdateNetworkError => "update.network_error",
    UpdateTimeout => "update.timeout",
    UpdateHttpError => "update.http_error",
    UpdateTooLarge => "update.too_large",
    UpdateInvalidManifest => "update.invalid_manifest",
    UpdateUnsafeUrl => "update.unsafe_url",
    UpdateRedirectLimit => "update.redirect_limit",
    UpdateOpenFailed => "update.open_failed",
    On => "app.on",
    Off => "app.off",
}

pub fn current() -> String {
    rust_i18n::locale().to_string()
}

pub fn text(id: Text) -> String {
    text_in(id, &current())
}

pub fn text_in(id: Text, locale: &str) -> String {
    text_with_in(id, locale, &[])
}

pub fn text_with(id: Text, values: &[(&str, &str)]) -> String {
    text_with_in(id, &current(), values)
}

pub fn text_with_in(id: Text, locale: &str, values: &[(&str, &str)]) -> String {
    translate_in(locale, id.key(), values).unwrap_or_else(|| id.key().to_owned())
}

pub fn translate_in(locale: &str, key: &str, values: &[(&str, &str)]) -> Option<String> {
    let template = crate::_rust_i18n_try_translate(locale, key)?;
    let patterns = values.iter().map(|(key, _)| *key).collect::<Vec<_>>();
    let replacements = values
        .iter()
        .map(|(_, value)| (*value).to_owned())
        .collect::<Vec<_>>();
    Some(rust_i18n::replace_patterns(
        &template,
        &patterns,
        &replacements,
    ))
}

pub fn set_locale(preference: LocalePreference) {
    let system = matches!(preference, LocalePreference::System)
        .then(sys_locale::get_locale)
        .flatten();
    gpui_component::set_locale(resolve(preference, system.as_deref()));
}

fn resolve(preference: LocalePreference, system: Option<&str>) -> &'static str {
    match preference {
        LocalePreference::English => "en",
        LocalePreference::ChineseSimplified => "zh-CN",
        LocalePreference::System => {
            let language = system
                .unwrap_or_default()
                .trim()
                .split(['-', '_', '.', '@'])
                .next()
                .unwrap_or_default();
            if language.eq_ignore_ascii_case("zh") {
                "zh-CN"
            } else {
                "en"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;

    fn catalog(raw: &str) -> BTreeMap<String, String> {
        fn flatten(prefix: &str, value: &serde_json::Value, result: &mut BTreeMap<String, String>) {
            match value {
                serde_json::Value::Object(map) => {
                    for (key, value) in map {
                        if key == "_version" {
                            continue;
                        }
                        let key = if prefix.is_empty() {
                            key.clone()
                        } else {
                            format!("{prefix}.{key}")
                        };
                        flatten(&key, value, result);
                    }
                }
                serde_json::Value::String(text) => {
                    assert!(
                        result.insert(prefix.to_owned(), text.clone()).is_none(),
                        "duplicate key: {prefix}"
                    );
                }
                _ => panic!("translation must be a string: {prefix}"),
            }
        }
        let value = serde_saphyr::from_str(raw).expect("valid YAML catalog");
        let mut result = BTreeMap::new();
        flatten("", &value, &mut result);
        result
    }

    fn placeholders(template: &str) -> BTreeSet<&str> {
        let mut remaining = template;
        let mut result = BTreeSet::new();
        while let Some((_, tail)) = remaining.split_once("%{") {
            let (name, rest) = tail.split_once('}').expect("complete placeholder");
            assert!(
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            );
            result.insert(name);
            remaining = rest;
        }
        result
    }

    #[test]
    fn yaml_catalogs_have_identical_keys_placeholders_and_embedded_values() {
        let en = catalog(include_str!("../../locales/en.yml"));
        let zh = catalog(include_str!("../../locales/zh-CN.yml"));
        assert_eq!(en.keys().collect::<Vec<_>>(), zh.keys().collect::<Vec<_>>());
        for (key, template) in &en {
            assert!(
                !template.is_empty() && !zh[key].is_empty(),
                "empty translation: {key}"
            );
            assert_eq!(placeholders(template), placeholders(&zh[key]), "key: {key}");
            assert_eq!(
                translate_in("en", key, &[]).as_deref(),
                Some(template.as_str())
            );
            assert_eq!(
                translate_in("zh-CN", key, &[]).as_deref(),
                Some(zh[key].as_str())
            );
        }
    }

    #[test]
    fn every_typed_key_and_engine_error_is_present_in_both_catalogs() {
        let en = catalog(include_str!("../../locales/en.yml"));
        let zh = catalog(include_str!("../../locales/zh-CN.yml"));
        for id in Text::ALL {
            assert!(
                en.contains_key(id.key()) && zh.contains_key(id.key()),
                "missing {:?}",
                id
            );
        }
        let expected = pdf_core::error::ERROR_CODES
            .into_iter()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        for translations in [&en, &zh] {
            let actual = translations
                .keys()
                .filter(|key| key.starts_with("error."))
                .cloned()
                .collect::<BTreeSet<_>>();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn explicit_translations_and_unknown_locale_fallback_are_deterministic() {
        assert_eq!(text_in(Text::AddPdfs, "en"), "Add PDFs");
        assert_eq!(text_in(Text::AddPdfs, "zh-CN"), "添加 PDF");
        assert_eq!(text_in(Text::AddPdfs, "fr-FR"), "Add PDFs");
        assert!(translate_in("en", "unknown.key", &[]).is_none());
    }

    #[test]
    fn interpolation_never_reprocesses_inserted_values() {
        assert_eq!(
            text_with_in(
                Text::SavedPercent,
                "en",
                &[("path", "/tmp/%{percent}.pdf"), ("percent", "25")]
            ),
            "Saved 25% to /tmp/%{percent}.pdf"
        );
        assert_eq!(
            text_with_in(
                Text::Progress,
                "zh-CN",
                &[("phase", "%{percent} 分析中"), ("percent", "25")]
            ),
            "%{percent} 分析中 · 25%"
        );
        assert_eq!(text_with_in(Text::Quality, "en", &[]), "Quality %{value}");
    }

    #[test]
    fn system_locale_normalization_and_explicit_preferences() {
        for system in [
            "zh",
            "zh-CN",
            "zh-Hans-CN",
            "zh_TW.UTF-8",
            " ZH_cn@variant ",
            "zh-Hant-HK",
        ] {
            assert_eq!(
                resolve(LocalePreference::System, Some(system)),
                "zh-CN",
                "{system}"
            );
            assert_eq!(resolve(LocalePreference::English, Some(system)), "en");
        }
        for system in [
            None,
            Some(""),
            Some("C"),
            Some("POSIX"),
            Some("en-US"),
            Some("de_DE.UTF-8"),
            Some("zhh"),
        ] {
            assert_eq!(
                resolve(LocalePreference::System, system),
                "en",
                "{system:?}"
            );
            assert_eq!(
                resolve(LocalePreference::ChineseSimplified, system),
                "zh-CN"
            );
        }
    }
}
