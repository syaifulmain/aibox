//! Palette token, determinism, contrast, cache, and theme parser invariants.
//!
//! Everything here runs off fixture text: no GPU, display server, or desktop
//! session is touched.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use aibox_core::theme::{
    contrast_ratio, derive_palette, derive_palette_uncached, derive_palette_with_options,
    parse_colors, parse_colors_file, read_key, read_string_key, validate_palette_contrast,
    ModeOverride, Palette, PaletteCache, PaletteOptions, Rgb, Rgba, ThemeColors,
};

const FIXTURE_COUNT: usize = 23;
const TOKEN_COUNT: usize = 49;
const CACHE_BOUND: usize = 64;

/// Every palette token in its documented order. QML, JSON, and the text dump all
/// depend on this exact list, so it is pinned here instead of inferred.
const EXPECTED_TOKENS: [&str; TOKEN_COUNT] = [
    "surfaceCanvas",
    "surfaceCard",
    "surfaceSidebar",
    "surfaceInput",
    "surfaceRaised",
    "surfaceSelected",
    "surfaceTrack",
    "surfaceOverlay",
    "borderSubtle",
    "borderStrong",
    "borderFocus",
    "textPrimary",
    "textSecondary",
    "textMuted",
    "textDisabled",
    "textOnAccent",
    "accent",
    "accentText",
    "accentSurface",
    "accentBorder",
    "onAccent",
    "danger",
    "dangerText",
    "dangerSurface",
    "dangerBorder",
    "onDanger",
    "success",
    "successText",
    "successSurface",
    "successBorder",
    "onSuccess",
    "warning",
    "warningText",
    "warningSurface",
    "warningBorder",
    "onWarning",
    "info",
    "infoText",
    "infoSurface",
    "infoBorder",
    "onInfo",
    "scrim",
    "scrimStrong",
    "selection",
    "selectionText",
    "chart1",
    "chart2",
    "chart3",
    "chart4",
];

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("themes")
}

fn fixture_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(fixtures_dir())
        .expect("theme fixtures directory")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("toml"))
        .collect();
    paths.sort();
    assert_eq!(
        paths.len(),
        FIXTURE_COUNT,
        "expected all {FIXTURE_COUNT} Omarchy theme fixtures"
    );
    paths
}

fn fixture_text(name: &str) -> String {
    fs::read_to_string(fixtures_dir().join(name)).expect("read theme fixture")
}

fn fixtures() -> Vec<(String, ThemeColors)> {
    fixture_paths()
        .into_iter()
        .map(|path| {
            let name = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .expect("fixture stem")
                .to_string();
            let text = fs::read_to_string(&path).expect("read theme fixture");
            (name, parse_colors(&text))
        })
        .collect()
}

fn options(mode_override: ModeOverride, high_contrast: bool) -> PaletteOptions {
    PaletteOptions {
        mode_override,
        high_contrast,
    }
}

fn token_names(palette: &Palette) -> Vec<&'static str> {
    palette
        .color_tokens()
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// Splits a `format_dump()` output into its header and `(token, hex)` pairs.
fn parse_dump(dump: &str) -> (String, Vec<(String, String)>) {
    let mut lines = dump.lines();
    let header = lines.next().expect("dump header").to_string();
    let entries = lines
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts.next().expect("dump token name").to_string();
            let hex = parts.next().expect("dump token hex").to_string();
            (name, hex)
        })
        .collect();
    (header, entries)
}

#[test]
fn color_tokens_are_49_unique_and_stable() {
    for (name, colors) in fixtures() {
        for opts in [
            options(ModeOverride::Auto, false),
            options(ModeOverride::Light, false),
            options(ModeOverride::Dark, true),
        ] {
            let palette = derive_palette_uncached(&colors, opts);
            let tokens = palette.color_tokens();
            assert_eq!(tokens.len(), TOKEN_COUNT, "{name}: token count");
            assert_eq!(
                token_names(&palette),
                EXPECTED_TOKENS.to_vec(),
                "{name}: token order drifted"
            );

            let unique: HashSet<&'static str> = token_names(&palette).into_iter().collect();
            assert_eq!(unique.len(), TOKEN_COUNT, "{name}: duplicate token name");

            let hex_tokens = palette.tokens();
            assert_eq!(hex_tokens.len(), TOKEN_COUNT, "{name}: hex token count");
            for ((token_name, rgba), (hex_name, hex)) in tokens.iter().zip(hex_tokens) {
                assert_eq!(*token_name, hex_name, "{name}: tokens() order drifted");
                assert_eq!(hex, rgba.to_qml_hex(), "{name}: {token_name} hex mismatch");
            }
        }
    }
}

#[test]
fn palette_serialization_uses_the_same_token_names() {
    let colors = parse_colors(&fixture_text("tokyo-night.toml"));
    let palette = derive_palette_uncached(&colors, PaletteOptions::default());
    let value = serde_json::to_value(palette).expect("serialize palette");
    let object = value.as_object().expect("palette serializes to an object");

    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut expected: Vec<&str> = EXPECTED_TOKENS.to_vec();
    expected.push("isDark");
    expected.sort_unstable();
    assert_eq!(keys, expected, "JSON wire keys drifted from the token list");

    // Every serialized value must be the exact QML hex of its token.
    for (name, rgba) in palette.color_tokens() {
        let serialized = object
            .get(name)
            .and_then(|value| value.as_str())
            .unwrap_or_else(|| panic!("missing serialized token {name}"));
        assert_eq!(serialized, rgba.to_qml_hex(), "{name}: serialized hex");
    }
}

#[test]
fn derive_palette_is_deterministic_for_identical_input() {
    for (name, colors) in fixtures() {
        for opts in [
            options(ModeOverride::Auto, false),
            options(ModeOverride::Auto, true),
            options(ModeOverride::Light, false),
            options(ModeOverride::Dark, false),
        ] {
            let first = derive_palette_uncached(&colors, opts);
            let second = derive_palette_uncached(&colors, opts);
            assert_eq!(
                first, second,
                "{name} ({opts:?}): derive is not deterministic"
            );

            // The process-wide cache must return the identical value, not a lookalike.
            let cached = derive_palette_with_options(&colors, opts);
            assert_eq!(first, cached, "{name} ({opts:?}): cache changed the result");
        }
    }

    let colors = parse_colors(&fixture_text("tokyo-night.toml"));
    assert_eq!(
        derive_palette(&colors),
        derive_palette_uncached(&colors, PaletteOptions::default()),
        "derive_palette must equal the uncached derivation for default options"
    );

    // Options must actually change the derivation; otherwise the tests above
    // would only prove that one palette is returned four times.
    let normal = derive_palette_uncached(&colors, options(ModeOverride::Auto, false));
    let high_contrast = derive_palette_uncached(&colors, options(ModeOverride::Auto, true));
    let light = derive_palette_uncached(&colors, options(ModeOverride::Light, false));
    assert_ne!(
        normal, high_contrast,
        "high contrast must alter the palette"
    );
    assert_ne!(normal, light, "mode override must alter the palette");
}

#[test]
fn derived_alpha_channels_are_bounded_and_scrims_ordered() {
    for (name, colors) in fixtures() {
        for opts in [
            options(ModeOverride::Auto, false),
            options(ModeOverride::Light, false),
            options(ModeOverride::Dark, false),
            options(ModeOverride::Auto, true),
        ] {
            let palette = derive_palette_uncached(&colors, opts);
            for (token, rgba) in palette.color_tokens() {
                if token == "scrim" || token == "scrimStrong" {
                    assert!(
                        rgba.3 > 0,
                        "{name} ({opts:?}): {token} alpha must be visible"
                    );
                    assert!(
                        rgba.3 < 255,
                        "{name} ({opts:?}): {token} must stay translucent"
                    );
                } else {
                    assert_eq!(rgba.3, 255, "{name} ({opts:?}): {token} must stay opaque");
                }
            }
            assert!(
                palette.scrim.3 < palette.scrim_strong.3,
                "{name} ({opts:?}): strong scrim must be more opaque than the scrim"
            );
        }
    }
}

#[test]
fn with_alpha_and_qml_argb_clamp_invalid_opacity() {
    let black = Rgb::BLACK;
    for (alpha, expected) in [
        (-1.0, 0u8),
        (0.0, 0),
        (0.5, 128),
        (1.0, 255),
        (2.0, 255),
        (f64::NAN, 0),
        (f64::INFINITY, 255),
        (f64::NEG_INFINITY, 0),
    ] {
        assert_eq!(
            Rgba::with_alpha(black, alpha).3,
            expected,
            "with_alpha({alpha})"
        );
        assert_eq!(
            black.to_qml_argb(alpha),
            format!("#{expected:02x}000000"),
            "to_qml_argb({alpha})"
        );
    }
}

#[test]
fn invalid_theme_color_strings_fall_back_without_panicking() {
    let mut garbage = ThemeColors::default();
    for field in [
        &mut garbage.accent,
        &mut garbage.background,
        &mut garbage.dark_background,
        &mut garbage.darker_background,
        &mut garbage.lighter_background,
        &mut garbage.foreground,
        &mut garbage.base_foreground,
        &mut garbage.light_foreground,
        &mut garbage.bright_foreground,
        &mut garbage.dark_foreground,
        &mut garbage.muted,
        &mut garbage.raw_muted,
        &mut garbage.selection,
        &mut garbage.green,
        &mut garbage.red,
        &mut garbage.yellow,
        &mut garbage.orange,
        &mut garbage.cyan,
        &mut garbage.blue,
        &mut garbage.magenta,
    ] {
        *field = "#not-a-color".to_string();
    }

    for is_dark in [true, false] {
        let mut colors = garbage.clone();
        colors.is_dark = is_dark;
        for opts in [
            options(ModeOverride::Auto, false),
            options(ModeOverride::Auto, true),
        ] {
            let palette = derive_palette_uncached(&colors, opts);
            assert_eq!(palette.is_dark, is_dark);
            assert!(
                validate_palette_contrast(&palette, opts.high_contrast).is_empty(),
                "garbage input must still derive a contrast-safe palette ({is_dark}, {opts:?})"
            );
            // Every fallback still produces a readable six-digit hex token.
            for (token, rgba) in palette.color_tokens() {
                assert_eq!(rgba.to_hex().len(), 7, "{token} must stay #rrggbb");
            }
        }
    }
}

#[test]
fn format_dump_round_trips_every_token() {
    for (name, colors) in fixtures() {
        for opts in [
            options(ModeOverride::Auto, false),
            options(ModeOverride::Light, false),
        ] {
            let palette = derive_palette_uncached(&colors, opts);
            let dump = palette.format_dump();
            let (header, entries) = parse_dump(&dump);

            assert_eq!(
                header,
                format!("mode: {}", if palette.is_dark { "dark" } else { "light" }),
                "{name}: dump header"
            );
            assert_eq!(entries.len(), TOKEN_COUNT, "{name}: dumped token count");

            let expected = palette.color_tokens();
            for ((name, hex), (token, rgba)) in entries.iter().zip(expected) {
                assert_eq!(name, token, "dump token order drifted");
                let decoded = Rgba::from_hex(hex).unwrap_or_else(|| panic!("dump hex {hex}"));
                assert_eq!(decoded, rgba, "{name}: dump hex for {token} round-trips");

                let ratio_line = format!(
                    "(vs card: {:.2}:1)",
                    contrast_ratio(rgba.rgb(), palette.surface_card.rgb())
                );
                if rgba.3 == 255 {
                    assert!(
                        dump.contains(&ratio_line),
                        "{name}: {token} must print its card contrast ratio"
                    );
                } else {
                    assert!(
                        !dump
                            .lines()
                            .any(|line| line.starts_with(&format!("{token:<18}"))
                                && line.contains("vs card")),
                        "{name}: translucent {token} must not print an opaque contrast ratio"
                    );
                }
            }
        }
    }
}

#[test]
fn validate_palette_contrast_accepts_all_23_fixtures_in_every_mode() {
    let modes = [
        options(ModeOverride::Auto, false),
        options(ModeOverride::Auto, true),
        options(ModeOverride::Light, false),
        options(ModeOverride::Light, true),
        options(ModeOverride::Dark, false),
        options(ModeOverride::Dark, true),
    ];

    for (name, colors) in fixtures() {
        for opts in modes {
            let palette = derive_palette_uncached(&colors, opts);
            let violations = validate_palette_contrast(&palette, opts.high_contrast);
            assert!(
                violations.is_empty(),
                "{name} ({opts:?}) failed contrast validation: {violations:?}"
            );
        }
    }
}

#[test]
fn high_contrast_increases_ratios_instead_of_only_recoloring() {
    // (label, token accessor, high-contrast minimum). Text targets AAA 7:1,
    // borders and chart hues target the WCAG non-text 3:1 floor.
    type Pair = (&'static str, fn(&Palette) -> Rgb, f64);
    let pairs: [Pair; 12] = [
        ("textPrimary", |p| p.text_primary.rgb(), 7.0),
        ("textSecondary", |p| p.text_secondary.rgb(), 7.0),
        ("textMuted", |p| p.text_muted.rgb(), 7.0),
        ("accentText", |p| p.accent_text.rgb(), 7.0),
        ("dangerText", |p| p.danger_text.rgb(), 7.0),
        ("successText", |p| p.success_text.rgb(), 7.0),
        ("warningText", |p| p.warning_text.rgb(), 7.0),
        ("infoText", |p| p.info_text.rgb(), 7.0),
        ("borderSubtle", |p| p.border_subtle.rgb(), 3.0),
        ("borderStrong", |p| p.border_strong.rgb(), 3.0),
        ("accentBorder", |p| p.accent_border.rgb(), 3.0),
        ("chart1", |p| p.chart_1.rgb(), 3.0),
    ];

    let mut strictly_raised = 0usize;
    for (name, colors) in fixtures() {
        for mode in [ModeOverride::Auto, ModeOverride::Light, ModeOverride::Dark] {
            let normal = derive_palette_uncached(&colors, options(mode, false));
            let high = derive_palette_uncached(&colors, options(mode, true));
            assert_eq!(normal.is_dark, high.is_dark, "{name} ({mode:?}): polarity");

            for (label, token, minimum) in pairs {
                let normal_ratio = contrast_ratio(token(&normal), normal.surface_card.rgb());
                let high_ratio = contrast_ratio(token(&high), high.surface_card.rgb());
                assert!(
                    high_ratio + 1e-9 >= normal_ratio,
                    "{name} ({mode:?}): {label} ratio dropped from {normal_ratio:.3} to {high_ratio:.3} in high contrast"
                );
                assert!(
                    high_ratio >= minimum - 1e-9,
                    "{name} ({mode:?}): {label} must reach {minimum}:1 in high contrast, got {high_ratio:.3}"
                );
                if high_ratio > normal_ratio + 1e-9 {
                    strictly_raised += 1;
                }
            }
        }
    }
    assert!(
        strictly_raised > 0,
        "high contrast must raise at least one contrast ratio"
    );

    // Muted text is the clearest case: normal mode targets 4.5:1, high contrast 7:1.
    let colors = parse_colors(&fixture_text("tokyo-night.toml"));
    let normal = derive_palette_uncached(&colors, options(ModeOverride::Auto, false));
    let high = derive_palette_uncached(&colors, options(ModeOverride::Auto, true));
    let normal_ratio = contrast_ratio(normal.text_muted.rgb(), normal.surface_card.rgb());
    let high_ratio = contrast_ratio(high.text_muted.rgb(), high.surface_card.rgb());
    assert!(normal_ratio >= 4.5 - 1e-9);
    assert!(high_ratio > normal_ratio);
}

#[test]
fn deliberately_bad_palette_reports_the_expected_violations() {
    let colors = parse_colors(&fixture_text("tokyo-night.toml"));
    let good = derive_palette_uncached(&colors, PaletteOptions::default());
    assert!(
        validate_palette_contrast(&good, false).is_empty(),
        "baseline palette must be clean before mutating it"
    );

    let mut bad = good;
    bad.text_primary = good.surface_card;
    bad.text_secondary = good.surface_card;
    bad.border_strong = good.surface_card;
    bad.chart_1 = good.surface_card;
    bad.accent_text = good.surface_card;
    bad.on_danger = good.danger;

    let violations = validate_palette_contrast(&bad, false);
    let pairs: HashSet<&str> = violations.iter().map(|violation| violation.pair).collect();
    for expected in [
        "textPrimary vs surfaceCard",
        "textSecondary vs surfaceCard",
        "borderStrong vs surfaceCard",
        "chart1 vs surfaceCard",
        "accentText vs surfaceCard",
        "onDanger vs danger",
    ] {
        assert!(
            pairs.contains(expected),
            "missing expected violation {expected}; got {pairs:?}"
        );
    }

    let text_primary = violations
        .iter()
        .find(|violation| violation.pair == "textPrimary vs surfaceCard")
        .expect("textPrimary violation");
    assert!((text_primary.actual - 1.0).abs() < 1e-9);
    assert_eq!(text_primary.minimum, 7.0);
    assert_eq!(text_primary.fg, good.surface_card.rgb());
    assert_eq!(text_primary.bg, good.surface_card.rgb());

    let on_danger = violations
        .iter()
        .find(|violation| violation.pair == "onDanger vs danger")
        .expect("onDanger violation");
    assert!((on_danger.actual - 1.0).abs() < 1e-9);
    assert_eq!(on_danger.minimum, 4.5);

    let high_violations = validate_palette_contrast(&bad, true);
    assert!(
        high_violations
            .iter()
            .any(|violation| violation.pair == "textSecondary vs surfaceCard"
                && (violation.minimum - 7.0).abs() < 1e-9),
        "high contrast must require 7:1 for secondary text"
    );
}

#[test]
fn palette_cache_hit_miss_len_and_empty_track_entries() {
    let colors = parse_colors(&fixture_text("tokyo-night.toml"));
    let opts = PaletteOptions::default();
    let mut cache = PaletteCache::new();

    assert!(cache.is_empty(), "new cache starts empty");
    assert_eq!(cache.len(), 0);
    assert_eq!(cache.hits(), 0);
    assert_eq!(cache.misses(), 0);

    let first = cache.get_or_derive(&colors, opts);
    assert_eq!(first, derive_palette_uncached(&colors, opts));
    assert_eq!(cache.misses(), 1);
    assert_eq!(cache.hits(), 0);
    assert_eq!(cache.len(), 1);
    assert!(!cache.is_empty());

    let second = cache.get_or_derive(&colors, opts);
    assert_eq!(first, second, "cache hit must return the identical palette");
    assert_eq!(cache.misses(), 1, "a hit must not count as a miss");
    assert_eq!(cache.hits(), 1);
    assert_eq!(cache.len(), 1, "a hit must not insert a second entry");

    let high_contrast = cache.get_or_derive(&colors, options(ModeOverride::Auto, true));
    assert_ne!(high_contrast, first);
    assert_eq!(cache.misses(), 2);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.hits(), 1);

    let replay = cache.get_or_derive(&colors, options(ModeOverride::Auto, true));
    assert_eq!(replay, high_contrast);
    assert_eq!(cache.hits(), 2);
    assert_eq!(cache.len(), 2);

    assert_eq!(cache.len(), 2, "len tracks the derive entries");
    assert_eq!(cache.misses(), cache.hits(), "two distinct keys, two hits");
}

#[test]
fn palette_cache_evicts_when_the_bound_is_reached() {
    let base = parse_colors(&fixture_text("tokyo-night.toml"));
    let mut cache = PaletteCache::new();
    let opts = PaletteOptions::default();
    let insertions = CACHE_BOUND + 36;

    for index in 0..insertions {
        let mut colors = base.clone();
        // One distinct accent per iteration keeps every derive key unique.
        colors.accent = format!("#{:06x}", 0x101010 + index);
        cache.get_or_derive(&colors, opts);
        assert!(
            cache.len() <= CACHE_BOUND,
            "cache grew to {} entries after {index} inserts",
            cache.len()
        );
    }

    assert_eq!(cache.misses(), insertions as u64);
    assert_eq!(cache.hits(), 0);
    assert!(
        cache.len() < insertions,
        "cache must evict instead of growing without bound"
    );
    assert_eq!(
        cache.len(),
        insertions % CACHE_BOUND,
        "the cache must clear at the bound, not grow past it"
    );
}

#[test]
fn content_cache_skips_reparse_and_evicts_oldest() {
    let text = fixture_text("tokyo-night.toml");
    let opts = PaletteOptions::default();
    let mut cache = PaletteCache::new();

    let (colors, palette) = cache.get_or_parse_and_derive(&text, opts);
    assert_eq!(colors, parse_colors(&text));
    assert_eq!(palette, derive_palette_uncached(&colors, opts));
    let misses_after_first = cache.misses();
    let hits_after_first = cache.hits();

    let (again_colors, again_palette) = cache.get_or_parse_and_derive(&text, opts);
    assert_eq!(again_colors, colors);
    assert_eq!(again_palette, palette);
    assert_eq!(
        cache.hits(),
        hits_after_first + 1,
        "identical content must be a cache hit"
    );
    assert_eq!(
        cache.misses(),
        misses_after_first,
        "a content hit must not re-derive"
    );

    // Fill past the bound with distinct text, then prove the oldest entry is gone.
    let texts: Vec<String> = (0..=CACHE_BOUND)
        .map(|index| format!("accent = \"#{:06x}\"\n", 0x200000 + index))
        .collect();
    for text in &texts {
        cache.get_or_parse_and_derive(text, opts);
    }
    assert!(
        cache.len() <= CACHE_BOUND,
        "derive cache must stay bounded while filling the content cache"
    );

    let misses_before_reload = cache.misses();
    cache.get_or_parse_and_derive(&text, opts);
    assert!(
        cache.misses() > misses_before_reload,
        "the oldest content entry must be evicted at the bound"
    );
}

#[test]
fn parser_falls_back_for_missing_and_invalid_fields() {
    let empty = parse_colors("");
    let defaults = ThemeColors::default();
    assert!(empty.is_dark);
    assert_eq!(empty.mode, "dark");
    assert_eq!(empty.accent, defaults.accent);

    // Invalid hex forms must be ignored, never partially accepted.
    for invalid in [
        "accent = \"#GGGGGG\"\n",
        "accent = \"#12345\"\n",
        "accent = \"123456\"\n",
        "accent = \"#1234567\"\n",
        "accent = \"#12345678\"\n",
        "accent = 123456\n",
        "accent = \"\"\n",
        "accent\n",
    ] {
        let colors = parse_colors(invalid);
        assert_eq!(
            colors.accent, defaults.accent,
            "invalid accent must fall back: {invalid:?}"
        );
        assert_eq!(read_key(invalid, "accent", "#000001"), "#000001");
    }

    // A missing field keeps its default, a present field overrides it.
    let partial = parse_colors("accent = \"#112233\"\n");
    assert_eq!(partial.accent, "#112233");
    assert_eq!(partial.red, defaults.red);
    assert_eq!(partial.background, defaults.background);

    let light = parse_colors("mode = \"light\"\n");
    assert!(!light.is_dark);
    assert_eq!(light.mode, "light");
    assert_eq!(light.background, ThemeColors::default_light().background);

    // Luminance decides when mode is absent.
    assert!(!parse_colors("background = \"#ffffff\"\n").is_dark);
    assert!(parse_colors("background = \"#101218\"\n").is_dark);
}

#[test]
fn parser_handles_comments_crlf_and_bom() {
    let lf = concat!(
        "# Omarchy colors\n",
        "[theme]\n",
        "\n",
        "  accent   =   \"#7aa2f7\"   # trailing comment\n",
        "background = '#0e0e10'\n",
        "red = \"#f7768e\"\n",
        "mode = \"dark\"\n",
    );
    let baseline = parse_colors(lf);
    assert_eq!(baseline.accent, "#7aa2f7");
    assert_eq!(baseline.background, "#0e0e10");
    assert_eq!(baseline.red, "#f7768e");
    assert!(baseline.is_dark);

    let crlf = lf.replace('\n', "\r\n");
    assert_eq!(parse_colors(&crlf), baseline, "CRLF must parse identically");

    // A UTF-8 BOM must not swallow the first key. The key has to be the very
    // first thing in the file, otherwise the BOM only decorates a comment.
    let key_first = "accent = \"#7aa2f7\"\nmode = \"dark\"\nred = \"#f7768e\"\n";
    let bom = format!("\u{feff}{key_first}");
    let bom_expected = parse_colors(key_first);
    assert_eq!(
        parse_colors(&bom),
        bom_expected,
        "a BOM-prefixed colors.toml must parse identically"
    );
    assert_eq!(read_key(&bom, "accent", "#000000"), "#7aa2f7");
    assert_eq!(
        read_string_key(&bom, "accent").as_deref(),
        Some("#7aa2f7"),
        "a BOM must not hide the first key from read_string_key"
    );

    // BOM plus CRLF, the worst realistic combination.
    let bom_crlf = format!("\u{feff}{}", lf.replace('\n', "\r\n"));
    assert_eq!(parse_colors(&bom_crlf), baseline);
}

#[test]
fn parser_keeps_the_first_duplicate_key() {
    let duplicate = concat!(
        "accent = \"#111111\"\n",
        "accent = \"#222222\"\n",
        "mode = \"light\"\n",
        "mode = \"dark\"\n",
        "background = \"#ffffff\"\n",
        "background = \"#000000\"\n",
    );
    let colors = parse_colors(duplicate);
    assert_eq!(colors.accent, "#111111", "first duplicate must win");
    assert_eq!(colors.mode, "light", "first mode must win");
    assert_eq!(colors.background, "#ffffff", "first background must win");
    assert_eq!(read_key(duplicate, "accent", "#000000"), "#111111");
    assert_eq!(read_string_key(duplicate, "mode").as_deref(), Some("light"));

    // A malformed first value must not block a valid later one.
    let recoverable = "accent = \"#GGGGGG\"\naccent = \"#333333\"\n";
    assert_eq!(parse_colors(recoverable).accent, "#333333");
}

#[test]
fn read_key_and_string_helpers_are_strict_and_fall_back() {
    let text = concat!(
        "accent = \"#7aa2f7\"\n",
        "mode = \"dark\"\n",
        "background = \"#0e0e10\"\n",
        "muted = \"\"\n",
    );
    assert_eq!(read_key(text, "accent", "#000000"), "#7aa2f7");
    assert_eq!(read_key(text, "missing", "#abcdef"), "#abcdef");
    assert_eq!(read_key(text, "mode", "#abcdef"), "#abcdef");
    assert_eq!(read_string_key(text, "mode").as_deref(), Some("dark"));
    assert_eq!(
        read_string_key(text, "accent").as_deref(),
        Some("#7aa2f7"),
        "quoted hex values are also valid strings"
    );
    assert_eq!(
        read_string_key(text, "muted"),
        None,
        "empty values are rejected"
    );
    assert_eq!(read_string_key(text, "absent"), None);

    let missing = Path::new("/nonexistent/aibox-theme/colors.toml");
    let fallback = parse_colors_file(missing.to_str().expect("utf-8 path"));
    assert_eq!(fallback, ThemeColors::default());
}
