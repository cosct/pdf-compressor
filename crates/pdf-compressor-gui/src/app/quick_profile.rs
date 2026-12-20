//! Pure editor state for the shared right-click / CLI quick profile.
//! Persistence and version migrations remain in `pdf_core::quick_profile`.

use std::{error::Error, fmt};

use pdf_core::{BilevelCodec, models::QuickProfilePayload};

use super::{
    presets::Presets,
    settings::{MAX_TARGET_SIZE_MB, Preset},
};

const BYTES_PER_MIB: f64 = 1024.0 * 1024.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetUnit {
    Kb,
    Mb,
    Gb,
}

impl TargetUnit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Kb => "KB",
            Self::Mb => "MB",
            Self::Gb => "GB",
        }
    }

    fn bytes_per_unit(self) -> f64 {
        match self {
            Self::Kb => 1024.0,
            Self::Mb => BYTES_PER_MIB,
            Self::Gb => 1024.0 * BYTES_PER_MIB,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    Color,
    Gray,
    BlackWhite,
}

impl ColorMode {
    fn from_fields(grayscale: bool, codec: BilevelCodec) -> Self {
        if !grayscale {
            // G4 is also the color-preserving default, not a grayscale request.
            Self::Color
        } else if codec == BilevelCodec::Jpeg {
            Self::Gray
        } else {
            Self::BlackWhite
        }
    }

    fn engine_fields(self) -> (bool, BilevelCodec) {
        match self {
            Self::Color => (false, BilevelCodec::CcittG4),
            Self::Gray => (true, BilevelCodec::Jpeg),
            Self::BlackWhite => (true, BilevelCodec::CcittG4),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuickProfileSettings {
    /// Also remembers the selected preset while target-size mode is active.
    pub preset: Preset,
    pub target_mode: bool,
    /// Uncommitted input, including invalid or incomplete text.
    pub target_size: String,
    pub target_unit: TargetUnit,
    pub color_mode: ColorMode,
}

impl QuickProfileSettings {
    /// `profile` should come from the core read API, which owns migrations.
    /// Only preset identity, target size and the color override are restored;
    /// compression parameters always come from the supplied saved presets.
    pub fn from_payload(profile: &QuickProfilePayload, presets: &Presets) -> Self {
        let preset = profile
            .preset
            .as_deref()
            .map(Preset::parse)
            .unwrap_or_default();
        let color_mode = if profile.grayscale.is_some() || profile.bilevel_codec.is_some() {
            ColorMode::from_fields(
                profile.grayscale.unwrap_or(false),
                BilevelCodec::from_optional_str(profile.bilevel_codec.as_deref()),
            )
        } else {
            let settings = presets.settings_for(preset);
            ColorMode::from_fields(settings.grayscale, settings.bilevel_codec)
        };

        Self {
            preset,
            target_mode: profile.target_size_bytes.is_some(),
            // No display rounding or clamping: even a one-byte budget must
            // roundtrip, and an invalid stored budget must remain detectable.
            target_size: profile
                .target_size_bytes
                .map(|bytes| (f64::from(bytes) / BYTES_PER_MIB).to_string())
                .unwrap_or_else(|| "5".to_owned()),
            target_unit: TargetUnit::Mb,
            color_mode,
        }
    }

    pub fn select_preset(&mut self, preset: Preset, presets: &Presets) {
        let settings = presets.settings_for(preset);
        self.preset = preset;
        self.target_mode = false;
        self.color_mode = ColorMode::from_fields(settings.grayscale, settings.bilevel_codec);
    }

    /// Validate even when selecting the current unit. An invalid input leaves
    /// both text and unit untouched; successful conversions use full precision.
    pub fn set_target_unit(&mut self, unit: TargetUnit) -> Result<(), TargetSizeError> {
        let mb = self.target_size_mb()?;
        if unit != self.target_unit {
            self.target_size = (mb * (BYTES_PER_MIB / unit.bytes_per_unit())).to_string();
            self.target_unit = unit;
        }
        Ok(())
    }

    pub fn to_payload(&self, presets: &Presets) -> Result<QuickProfilePayload, TargetSizeError> {
        let mut settings = presets.settings_for(self.preset);
        settings.preset = self.preset;
        (settings.grayscale, settings.bilevel_codec) = self.color_mode.engine_fields();
        settings.output_dir = None;
        settings.reference_max_image_edge_px = None;
        settings.target_file_size_mb = if self.target_mode {
            Some(self.target_size_mb()?)
        } else {
            None
        };
        let target_size_bytes = settings
            .target_size_bytes()
            .map(u32::try_from)
            .transpose()
            .map_err(|_| TargetSizeError)?;
        let payload = settings.to_engine_payload();

        Ok(QuickProfilePayload {
            // Keep "custom" as the editor identity, even though its engine
            // fallback is "maximum". All saved parameters are explicit below.
            preset: Some(self.preset.as_str().to_owned()),
            image_quality: payload.image_quality,
            max_image_size_percent: payload.max_image_size_percent.map(|value| value as u8),
            optimize_images: payload.optimize_images,
            compress_streams: payload.compress_streams,
            strip_metadata: payload.strip_metadata,
            grayscale: payload.grayscale,
            bilevel_codec: payload.bilevel_codec,
            subset_fonts: payload.subset_fonts,
            cmyk_conversion: payload.cmyk_conversion,
            target_size_bytes,
            // Current version and no legacy absolute-pixel cap.
            ..QuickProfilePayload::default()
        })
    }

    fn target_size_mb(&self) -> Result<f64, TargetSizeError> {
        let value = self
            .target_size
            .trim()
            .parse::<f64>()
            .map_err(|_| TargetSizeError)?;
        let mb = value * (self.target_unit.bytes_per_unit() / BYTES_PER_MIB);
        if !mb.is_finite()
            || mb <= 0.0
            || mb > MAX_TARGET_SIZE_MB
            || (mb * BYTES_PER_MIB).round() < 1.0
        {
            return Err(TargetSizeError);
        }
        // Validate before Settings::target_size_bytes can promote a rounded
        // zero to one byte. Do not normalize: that would clamp small budgets.
        Ok(mb)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetSizeError;

impl fmt::Display for TargetSizeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "target size must be finite, positive, at most {MAX_TARGET_SIZE_MB} MiB, and round to at least one byte"
        )
    }
}

impl Error for TargetSizeError {}

#[cfg(test)]
mod tests {
    use std::fs;

    use pdf_core::{
        CompressionSettings, CompressionSettingsOverrides,
        quick_profile::{
            QUICK_PROFILE_FILE_NAME, quick_profile_overrides, read_quick_profile_at,
            write_quick_profile_at,
        },
    };

    use super::super::settings::Settings;
    use super::*;

    const PRESETS: [Preset; 4] = [
        Preset::Conservative,
        Preset::Balanced,
        Preset::Maximum,
        Preset::Custom,
    ];
    const UNITS: [TargetUnit; 3] = [TargetUnit::Kb, TargetUnit::Mb, TargetUnit::Gb];

    fn draft(presets: &Presets) -> QuickProfileSettings {
        QuickProfileSettings::from_payload(&QuickProfilePayload::default(), presets)
    }

    fn target(raw: &str, unit: TargetUnit) -> QuickProfileSettings {
        QuickProfileSettings {
            target_mode: true,
            target_size: raw.to_owned(),
            target_unit: unit,
            ..draft(&Presets::default())
        }
    }

    fn assert_preset_fields(payload: &QuickProfilePayload, settings: &Settings) {
        assert_eq!(payload.image_quality, Some(settings.image_quality));
        assert_eq!(
            payload.max_image_size_percent.map(u16::from),
            Some(settings.max_image_size_percent)
        );
        assert_eq!(payload.optimize_images, Some(settings.optimize_images));
        assert_eq!(payload.compress_streams, Some(settings.compress_streams));
        assert_eq!(payload.strip_metadata, Some(settings.strip_metadata));
        assert_eq!(payload.subset_fonts, Some(settings.subset_fonts));
        assert_eq!(payload.cmyk_conversion, Some(settings.cmyk_conversion));
        assert!(payload.max_image_size_px.is_none());
    }

    fn assert_engine_fields(actual: &CompressionSettings, expected: &Settings) {
        assert_eq!(
            actual.preset.as_label(),
            pdf_core::CompressionPreset::from_optional_str(Some(expected.preset.as_str()))
                .as_label()
        );
        assert_eq!(actual.image_quality, expected.image_quality);
        assert_eq!(
            actual.max_image_size_percent,
            Some(expected.max_image_size_percent)
        );
        assert_eq!(actual.optimize_images, expected.optimize_images);
        assert_eq!(actual.compress_streams, expected.compress_streams);
        assert_eq!(actual.strip_metadata, expected.strip_metadata);
        assert_eq!(actual.grayscale, expected.grayscale);
        assert_eq!(actual.bilevel_codec, expected.bilevel_codec);
        assert_eq!(actual.subset_fonts, expected.subset_fonts);
        assert_eq!(actual.cmyk_conversion, expected.cmyk_conversion);
        assert_eq!(actual.output_dir, expected.output_dir);
    }

    #[test]
    fn four_presets_keep_their_identity_and_saved_default_parameters() {
        let presets = Presets::default();
        for (preset, quality, percent) in [
            (Preset::Conservative, 72, 84),
            (Preset::Balanced, 60, 68),
            (Preset::Maximum, 46, 52),
            (Preset::Custom, 46, 52),
        ] {
            let mut state = draft(&presets);
            state.select_preset(preset, &presets);
            let payload = state.to_payload(&presets).unwrap();
            assert_eq!(payload.preset.as_deref(), Some(preset.as_str()));
            assert_eq!(payload.image_quality, Some(quality));
            assert_eq!(payload.max_image_size_percent, Some(percent));
            assert_preset_fields(&payload, &presets.settings_for(preset));
            assert_eq!(state.color_mode, ColorMode::Color);
            assert_eq!(payload.grayscale, Some(false));
            assert_eq!(payload.bilevel_codec.as_deref(), Some("ccitt-g4"));
            assert_eq!(state.target_size, "5");
            assert_eq!(state.target_unit, TargetUnit::Mb);
            assert!(!state.target_mode);
            assert!(payload.target_size_bytes.is_none());
        }
    }

    #[test]
    fn parameters_follow_saved_customizations_not_the_loaded_quick_snapshot() {
        let mut presets = Presets::default();
        for (index, preset) in PRESETS.into_iter().enumerate() {
            presets.replace_profile(
                preset,
                Settings {
                    image_quality: 31 + index as u8,
                    max_image_size_percent: 57 + index as u16,
                    optimize_images: false,
                    compress_streams: false,
                    strip_metadata: false,
                    grayscale: true,
                    bilevel_codec: BilevelCodec::Jpeg,
                    subset_fonts: true,
                    cmyk_conversion: false,
                    ..Settings::for_preset(preset)
                },
            );
        }
        let presets = Presets::from_payload(presets.to_payload());
        for preset in PRESETS {
            let stale = QuickProfilePayload {
                preset: Some(preset.as_str().to_owned()),
                image_quality: Some(99),
                max_image_size_percent: Some(99),
                optimize_images: Some(true),
                compress_streams: Some(true),
                strip_metadata: Some(true),
                subset_fonts: Some(false),
                cmyk_conversion: Some(true),
                ..Default::default()
            };
            let state = QuickProfileSettings::from_payload(&stale, &presets);
            let payload = state.to_payload(&presets).unwrap();
            assert_preset_fields(&payload, &presets.settings_for(preset));
            assert_eq!(state.color_mode, ColorMode::Gray);
            assert_eq!(payload.grayscale, Some(true));
            assert_eq!(payload.bilevel_codec.as_deref(), Some("jpeg"));

            let mut updated = presets.clone();
            let mut settings = updated.settings_for(preset);
            settings.image_quality += 1;
            updated.replace_profile(preset, settings);
            let refreshed = state.to_payload(&updated).unwrap();
            assert_preset_fields(&refreshed, &updated.settings_for(preset));
        }
    }

    #[test]
    fn load_restores_target_preset_color_and_every_budget_bit() {
        let presets = Presets::default();
        let bytes = 5 * 1024 * 1024 + 1;
        let profile = QuickProfilePayload {
            preset: Some("custom".to_owned()),
            target_size_bytes: Some(bytes),
            grayscale: Some(true),
            bilevel_codec: Some("jpeg".to_owned()),
            ..Default::default()
        };
        let state = QuickProfileSettings::from_payload(&profile, &presets);
        assert_eq!(state.preset, Preset::Custom);
        assert!(state.target_mode);
        assert_eq!(state.target_unit, TargetUnit::Mb);
        assert_eq!(state.color_mode, ColorMode::Gray);
        assert_eq!(
            state.to_payload(&presets).unwrap().target_size_bytes,
            Some(bytes)
        );
    }

    #[test]
    fn missing_or_unknown_preset_resolves_to_balanced() {
        let presets = Presets::default();
        for name in [None, Some("balanced"), Some("unknown"), Some("")] {
            let profile = QuickProfilePayload {
                preset: name.map(str::to_owned),
                ..Default::default()
            };
            let state = QuickProfileSettings::from_payload(&profile, &presets);
            assert_eq!(state.preset, Preset::Balanced);
            assert!(!state.target_mode);
            assert_eq!(state.target_size, "5");
        }
    }

    #[test]
    fn explicit_color_fields_win_but_g4_alone_never_requests_black_and_white() {
        let mut presets = Presets::default();
        let mut balanced = presets.settings_for(Preset::Balanced);
        balanced.grayscale = true;
        balanced.bilevel_codec = BilevelCodec::Jpeg;
        presets.replace_profile(Preset::Balanced, balanced);
        for (grayscale, codec, expected) in [
            (None, None, ColorMode::Gray),
            (Some(false), None, ColorMode::Color),
            (None, Some("ccitt-g4"), ColorMode::Color),
            (None, Some("jpeg"), ColorMode::Color),
            (Some(false), Some("ccitt-g4"), ColorMode::Color),
            (Some(true), None, ColorMode::BlackWhite),
            (Some(true), Some("ccitt-g4"), ColorMode::BlackWhite),
            (Some(true), Some("unrecognized"), ColorMode::BlackWhite),
            (Some(true), Some("jpeg"), ColorMode::Gray),
        ] {
            let profile = QuickProfilePayload {
                grayscale,
                bilevel_codec: codec.map(str::to_owned),
                ..Default::default()
            };
            assert_eq!(
                QuickProfileSettings::from_payload(&profile, &presets).color_mode,
                expected,
                "grayscale={grayscale:?}, codec={codec:?}"
            );
        }
    }

    #[test]
    fn every_color_choice_maps_to_both_engine_fields_and_loads_back() {
        let presets = Presets::default();
        for (mode, grayscale, codec) in [
            (ColorMode::Color, false, "ccitt-g4"),
            (ColorMode::Gray, true, "jpeg"),
            (ColorMode::BlackWhite, true, "ccitt-g4"),
        ] {
            let mut state = draft(&presets);
            state.color_mode = mode;
            let payload = state.to_payload(&presets).unwrap();
            assert_eq!(payload.grayscale, Some(grayscale));
            assert_eq!(payload.bilevel_codec.as_deref(), Some(codec));
            assert_eq!(
                QuickProfileSettings::from_payload(&payload, &presets),
                state
            );
        }
    }

    #[test]
    fn selecting_any_preset_resets_color_and_mode_but_retains_target_input() {
        let mut presets = Presets::default();
        for (preset, mode) in [
            (Preset::Conservative, ColorMode::Color),
            (Preset::Balanced, ColorMode::Gray),
            (Preset::Maximum, ColorMode::BlackWhite),
            (Preset::Custom, ColorMode::Gray),
        ] {
            let mut saved = presets.settings_for(preset);
            (saved.grayscale, saved.bilevel_codec) = mode.engine_fields();
            presets.replace_profile(preset, saved);
            let mut state = target(" unfinished ", TargetUnit::Gb);
            state.color_mode = ColorMode::BlackWhite;
            state.select_preset(preset, &presets);
            assert_eq!(state.preset, preset);
            assert_eq!(state.color_mode, mode);
            assert!(!state.target_mode);
            assert_eq!(state.target_size, " unfinished ");
            assert_eq!(state.target_unit, TargetUnit::Gb);
            assert!(
                state
                    .to_payload(&presets)
                    .unwrap()
                    .target_size_bytes
                    .is_none()
            );

            state.target_mode = true;
            assert!(state.to_payload(&presets).is_err());
            state.target_size = "1".to_owned();
            let payload = state.to_payload(&presets).unwrap();
            assert_eq!(payload.preset.as_deref(), Some(preset.as_str()));
            assert_eq!(payload.target_size_bytes, Some(1024 * 1024 * 1024));
            assert_eq!(state.color_mode, mode);
        }
    }

    #[test]
    fn unit_labels_and_default_budget_conversion_are_binary_and_lossless() {
        assert_eq!(UNITS.map(TargetUnit::label), ["KB", "MB", "GB"]);
        let presets = Presets::default();
        let mut state = draft(&presets);
        state.target_mode = true;
        for (unit, raw) in [
            (TargetUnit::Kb, "5120"),
            (TargetUnit::Gb, "0.0048828125"),
            (TargetUnit::Mb, "5"),
        ] {
            state.set_target_unit(unit).unwrap();
            assert_eq!(state.target_unit, unit);
            assert_eq!(state.target_size, raw);
            assert_eq!(
                state.to_payload(&presets).unwrap().target_size_bytes,
                Some(5 * 1024 * 1024)
            );
        }
    }

    #[test]
    fn unit_roundtrips_preserve_small_odd_fractional_and_maximum_budgets() {
        let presets = Presets::default();
        for bytes in [
            1,
            3,
            65_537,
            104_858,
            5 * 1024 * 1024 + 1,
            2_147_483_647,
            2_147_483_648,
        ] {
            let profile = QuickProfilePayload {
                target_size_bytes: Some(bytes),
                ..Default::default()
            };
            let mut state = QuickProfileSettings::from_payload(&profile, &presets);
            for unit in UNITS.into_iter().cycle().take(12) {
                state.set_target_unit(unit).unwrap();
                assert_eq!(
                    state.to_payload(&presets).unwrap().target_size_bytes,
                    Some(bytes)
                );
            }
        }
        for raw in ["0.1", "1.2345678901234567"] {
            let mut state = target(raw, TargetUnit::Mb);
            let bytes = state.to_payload(&presets).unwrap().target_size_bytes;
            for unit in [TargetUnit::Gb, TargetUnit::Kb, TargetUnit::Mb] {
                state.set_target_unit(unit).unwrap();
                assert_eq!(state.to_payload(&presets).unwrap().target_size_bytes, bytes);
            }
            assert_eq!(state.target_size, raw);
        }
    }

    #[test]
    fn valid_raw_input_is_not_rewritten_by_save_or_same_unit_selection() {
        let presets = Presets::default();
        let mut state = target(" 1.2300e0 ", TargetUnit::Mb);
        let before = state.clone();
        assert_eq!(
            state.to_payload(&presets).unwrap().target_size_bytes,
            Some(1_289_748)
        );
        assert_eq!(state, before);
        state.set_target_unit(TargetUnit::Mb).unwrap();
        assert_eq!(state, before);
    }

    #[test]
    fn invalid_raw_input_and_unit_are_retained_on_all_failed_conversions() {
        let presets = Presets::default();
        for raw in [
            "",
            " ",
            "unfinished",
            "1 MB",
            "1,5",
            "0",
            "-0",
            "-1",
            "NaN",
            "inf",
            "-inf",
            "Infinity",
            "1e309",
            "1e9999",
            "1e-9999",
            "1e-100",
            "0x10",
            "18446744073709551615",
            "1.7976931348623157e308",
        ] {
            for original_unit in UNITS {
                let mut state = target(raw, original_unit);
                let before = state.clone();
                assert_eq!(state.to_payload(&presets).unwrap_err(), TargetSizeError);
                for next_unit in UNITS {
                    assert_eq!(state.set_target_unit(next_unit), Err(TargetSizeError));
                    assert_eq!(state, before, "raw={raw:?}, unit={original_unit:?}");
                }
            }
        }
    }

    #[test]
    fn byte_rounding_and_upper_bound_are_checked_before_clamping_or_conversion() {
        let presets = Presets::default();
        for unit in UNITS {
            for (bytes, expected) in [
                (0.5, 1),
                (1.0, 1),
                (1.5, 2),
                (1048.576, 1049),
                (2_147_483_647.0, 2_147_483_647),
                (2_147_483_648.0, 2_147_483_648),
            ] {
                let state = target(&(bytes / unit.bytes_per_unit()).to_string(), unit);
                assert_eq!(
                    state.to_payload(&presets).unwrap().target_size_bytes,
                    Some(expected)
                );
            }

            let below_half_byte = f64::from_bits(0.5_f64.to_bits() - 1);
            let max = MAX_TARGET_SIZE_MB * BYTES_PER_MIB / unit.bytes_per_unit();
            let above_max = f64::from_bits(max.to_bits() + 1);
            for raw in [
                (below_half_byte / unit.bytes_per_unit()).to_string(),
                above_max.to_string(),
            ] {
                let mut state = target(&raw, unit);
                let before = state.clone();
                assert_eq!(state.to_payload(&presets).unwrap_err(), TargetSizeError);
                for next_unit in UNITS {
                    assert_eq!(state.set_target_unit(next_unit), Err(TargetSizeError));
                    assert_eq!(state, before);
                }
            }
        }
    }

    #[test]
    fn target_validation_only_gates_payloads_in_target_mode() {
        let presets = Presets::default();
        for raw in ["", "not a number", "0", "NaN", "2049", "1e309"] {
            let mut state = target(raw, TargetUnit::Mb);
            state.target_mode = false;
            assert!(
                state
                    .to_payload(&presets)
                    .unwrap()
                    .target_size_bytes
                    .is_none()
            );
            assert_eq!(state.target_size, raw);
            assert_eq!(state.set_target_unit(TargetUnit::Gb), Err(TargetSizeError));
            state.target_mode = true;
            assert_eq!(state.to_payload(&presets).unwrap_err(), TargetSizeError);
        }
    }

    #[test]
    fn invalid_loaded_budgets_remain_visible_instead_of_being_silently_clamped() {
        let presets = Presets::default();
        for bytes in [0, 2_147_483_649, u32::MAX] {
            let profile = QuickProfilePayload {
                target_size_bytes: Some(bytes),
                ..Default::default()
            };
            let mut state = QuickProfileSettings::from_payload(&profile, &presets);
            assert!(state.target_mode);
            assert_eq!(
                state.target_size.parse::<f64>().unwrap() * BYTES_PER_MIB,
                f64::from(bytes)
            );
            assert_eq!(state.to_payload(&presets).unwrap_err(), TargetSizeError);
            state.target_mode = false;
            assert!(
                state
                    .to_payload(&presets)
                    .unwrap()
                    .target_size_bytes
                    .is_none()
            );
        }
    }

    #[test]
    fn quick_payload_excludes_job_output_reference_target_and_legacy_pixel_fields() {
        let dir = tempfile::tempdir().unwrap();
        let mut presets = Presets::default();
        presets.replace_profile(
            Preset::Custom,
            Settings {
                // Even a mismatched Settings label cannot replace the choice.
                preset: Preset::Conservative,
                image_quality: 39,
                max_image_size_percent: 61,
                reference_max_image_edge_px: Some(19_900),
                output_dir: Some(dir.path().join("job-output").to_string_lossy().into_owned()),
                target_file_size_mb: Some(99.0),
                ..Settings::default()
            },
        );
        let stale = QuickProfilePayload {
            preset: Some("custom".to_owned()),
            max_image_size_px: Some(7900),
            max_image_size_percent: Some(99),
            ..Default::default()
        };
        let state = QuickProfileSettings::from_payload(&stale, &presets);
        let payload = state.to_payload(&presets).unwrap();
        assert_eq!(payload.preset.as_deref(), Some("custom"));
        assert_eq!(payload.image_quality, Some(39));
        assert_eq!(payload.max_image_size_percent, Some(61));
        assert!(payload.max_image_size_px.is_none());
        assert!(payload.target_size_bytes.is_none());
        let json = serde_json::to_value(&payload).unwrap();
        for name in ["outputDir", "referenceMaxImageEdgePx", "targetFileSizeMb"] {
            assert!(json.get(name).is_none());
        }
        assert!(json["maxImageSizePx"].is_null());
    }

    #[test]
    fn saved_gui_profiles_roundtrip_and_resolve_with_the_same_cli_override_chain() {
        let dir = tempfile::tempdir().unwrap();
        let mut presets = Presets::default();
        for preset in PRESETS {
            let mut saved = presets.settings_for(preset);
            saved.image_quality = 43;
            saved.max_image_size_percent = 63;
            saved.optimize_images = false;
            saved.compress_streams = false;
            saved.cmyk_conversion = false;
            presets.replace_profile(preset, saved);
        }
        for preset in PRESETS {
            let path = dir.path().join(format!("{}.json", preset.as_str()));
            for mode in [ColorMode::Color, ColorMode::Gray, ColorMode::BlackWhite] {
                let mut state = draft(&presets);
                state.select_preset(preset, &presets);
                state.target_mode = true;
                state.target_size = "5.125".to_owned();
                state.color_mode = mode;
                let payload = state.to_payload(&presets).unwrap();
                write_quick_profile_at(&path, &payload).unwrap();
                let loaded = read_quick_profile_at(&path).unwrap();
                assert_eq!(
                    serde_json::to_value(&loaded).unwrap(),
                    serde_json::to_value(&payload).unwrap()
                );
                assert_eq!(QuickProfileSettings::from_payload(&loaded, &presets), state);
                assert_eq!(loaded.target_size_bytes.map(u64::from), Some(5_373_952));

                let mut expected = presets.settings_for(preset);
                (expected.grayscale, expected.bilevel_codec) = mode.engine_fields();
                let actual =
                    CompressionSettings::from_sources(None, quick_profile_overrides(&loaded));
                assert_engine_fields(&actual, &expected);

                // CLI explicit flags win; untouched fields retain the profile.
                let flags = CompressionSettingsOverrides {
                    image_quality: Some(88),
                    grayscale: Some(false),
                    ..Default::default()
                };
                let with_flags = CompressionSettings::from_sources(
                    None,
                    flags.or_else(quick_profile_overrides(&loaded)),
                );
                expected.image_quality = 88;
                expected.grayscale = false;
                assert_engine_fields(&with_flags, &expected);
            }
        }
    }

    #[test]
    fn reset_writes_an_empty_profile_not_materialized_saved_preset_parameters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUICK_PROFILE_FILE_NAME);
        let mut presets = Presets::default();
        let mut balanced = presets.settings_for(Preset::Balanced);
        balanced.image_quality = 39;
        balanced.grayscale = true;
        balanced.bilevel_codec = BilevelCodec::Jpeg;
        presets.replace_profile(Preset::Balanced, balanced);
        write_quick_profile_at(
            &path,
            &target("1", TargetUnit::Gb).to_payload(&presets).unwrap(),
        )
        .unwrap();

        // The UI's reset action passes Default directly to the core writer.
        write_quick_profile_at(&path, &QuickProfilePayload::default()).unwrap();
        let loaded = read_quick_profile_at(&path).unwrap();
        let json = serde_json::to_value(&loaded).unwrap();
        for (name, value) in json.as_object().unwrap() {
            if name != "version" {
                assert!(value.is_null(), "reset unexpectedly pinned {name}");
            }
        }
        let state = QuickProfileSettings::from_payload(&loaded, &presets);
        assert_eq!(state.preset, Preset::Balanced);
        assert!(!state.target_mode);
        assert_eq!(state.target_size, "5");
        assert_eq!(state.target_unit, TargetUnit::Mb);
        assert_eq!(state.color_mode, ColorMode::Gray);
        let cli = CompressionSettings::from_sources(None, quick_profile_overrides(&loaded));
        assert_engine_fields(&cli, &Settings::default());
    }

    #[test]
    fn core_migration_is_applied_before_gui_state_and_resave_uses_current_presets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUICK_PROFILE_FILE_NAME);
        let presets = Presets::default();
        for (version, expected_color) in [
            (1, ColorMode::BlackWhite),
            (2, ColorMode::BlackWhite),
            (3, ColorMode::Gray),
        ] {
            let legacy = serde_json::json!({
                "version": version,
                "preset": "maximum",
                "imageQuality": 77,
                "maxImageSizePx": 1200,
                "grayscale": true,
                "bilevelCodec": "jpeg",
                "cmykConversion": false,
                "targetSizeBytes": 2 * 1024 * 1024 + 1,
            });
            fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
            let migrated = read_quick_profile_at(&path).unwrap();
            let state = QuickProfileSettings::from_payload(&migrated, &presets);
            assert_eq!(state.preset, Preset::Maximum);
            assert_eq!(state.color_mode, expected_color);
            assert!(state.target_mode);
            let saved = state.to_payload(&presets).unwrap();
            assert_eq!(saved.version, QuickProfilePayload::default().version);
            assert_preset_fields(&saved, &presets.settings_for(Preset::Maximum));
            assert_eq!(saved.target_size_bytes, Some(2 * 1024 * 1024 + 1));
            write_quick_profile_at(&path, &saved).unwrap();
            let reloaded = read_quick_profile_at(&path).unwrap();
            assert_eq!(
                QuickProfileSettings::from_payload(&reloaded, &presets),
                state
            );
        }
    }

    #[test]
    fn corrupt_load_does_not_replace_the_editor_or_rewrite_the_broken_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUICK_PROFILE_FILE_NAME);
        let presets = Presets::default();
        let mut state = target("1.25", TargetUnit::Mb);
        state.color_mode = ColorMode::Gray;
        let before = state.clone();
        for raw in [
            "{ broken",
            r#"{"targetSizeBytes":4294967296}"#,
            r#"{"grayscale":"yes"}"#,
        ] {
            fs::write(&path, raw).unwrap();
            let result = read_quick_profile_at(&path).map(|profile| {
                state = QuickProfileSettings::from_payload(&profile, &presets);
            });
            assert!(result.is_err());
            assert_eq!(state, before);
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        }
    }

    #[test]
    fn failed_write_preserves_the_previous_profile_and_allows_retrying_the_draft() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUICK_PROFILE_FILE_NAME);
        let presets = Presets::default();
        write_quick_profile_at(&path, &draft(&presets).to_payload(&presets).unwrap()).unwrap();
        let previous = fs::read(&path).unwrap();
        let mut state = target("0.125", TargetUnit::Mb);
        state.color_mode = ColorMode::BlackWhite;
        let before = state.clone();
        let payload = state.to_payload(&presets).unwrap();
        // A regular file as the parent fails even when tests run as root.
        let blocked = path.join("cannot-create.json");
        assert!(write_quick_profile_at(&blocked, &payload).is_err());
        assert_eq!(fs::read(&path).unwrap(), previous);
        assert_eq!(state, before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        write_quick_profile_at(&path, &payload).unwrap();
        let loaded = read_quick_profile_at(&path).unwrap();
        assert_eq!(QuickProfileSettings::from_payload(&loaded, &presets), state);
    }

    #[test]
    fn target_error_implements_the_standard_error_contract() {
        let error: &dyn Error = &TargetSizeError;
        assert!(error.to_string().contains("2048 MiB"));
        assert!(error.source().is_none());
    }
}
