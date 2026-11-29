//! Offscreen visual regression across every Omarchy theme fixture.
//!
//! Each screen is fingerprinted with two complementary 64-bit hashes:
//!
//! * `dhash`: decode the PNG, downscale it to 9x8 grayscale and compare
//!   horizontally adjacent pixels (left > right sets one bit, row-major from
//!   the least significant bit). Catches spacing/layout and clipped-text
//!   regressions.
//! * `palette`: XOR of a deterministic mix of every 4-bit-per-channel colour
//!   bucket covering at least 0.5% of the pixels. A grayscale dHash is blind to
//!   hue changes in small accent areas, so this second hash makes palette
//!   regressions (the most common theme bug) visible while ignoring low-count
//!   antialiasing blends that differ with font hinting.
//!
//! A committed JSON baseline keeps the repository small while a Hamming
//! distance tolerance absorbs minor antialiasing differences.
//!
//! The test is `#[ignore]` so `./bin/test` stays fast. Run it explicitly:
//!
//! ```text
//! QT_QPA_PLATFORM=offscreen cargo test --manifest-path rust/Cargo.toml \
//!   -p aibox-app --release --locked --test theme_visual_diff \
//!   -- --ignored --nocapture
//! ```
//!
//! Refresh the baselines after an intentional visual change:
//!
//! ```text
//! UPDATE_VISUAL_BASELINES=1 QT_QPA_PLATFORM=offscreen cargo test \
//!   --manifest-path rust/Cargo.toml -p aibox-app --release --locked \
//!   --test theme_visual_diff -- --ignored --nocapture
//! ```
//!
//! Then rerun without `UPDATE_VISUAL_BASELINES` to confirm the new hashes
//! match. Two renders per theme are compared on every run, so a
//! non-deterministic screenshot fails before a baseline is trusted or written.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs;
use std::os::raw::{c_char, c_int};
use std::path::{Path, PathBuf};

use aibox_app as _;
use image::imageops::FilterType;
use image::{DynamicImage, GrayImage};
use serde::{Deserialize, Serialize};

extern "C" {
    fn aibox_test_init_gui_app();
    fn aibox_test_shutdown_gui_app();
    fn aibox_test_render_theme_matrix(
        theme_dir: *const c_char,
        out_dir: *const c_char,
        err_buf: *mut c_char,
        err_buf_len: c_int,
    ) -> c_int;
}

/// Maximum Hamming distance (in bits of 64) accepted per hash. Raise it only if
/// a specific screen proves flaky across supported Qt/font versions.
const HAMMING_TOLERANCE: u32 = 3;

const SCREENS: &[&str] = &["main", "settings", "create", "wipe", "gallery"];

const EXPECTED_THEME_COUNT: usize = 23;

const BASELINE_JSON: &str = "tests/visual-baselines/theme-hashes.json";

/// A palette bucket must cover this share of the image to enter the palette
/// hash (`1 / PALETTE_DIVISOR` pixels). Large areas keep the hash stable under
/// font hinting, which only perturbs low-count antialiasing blends.
const PALETTE_DIVISOR: u64 = 200;

/// theme -> screen -> fingerprints.
type Baseline = BTreeMap<String, BTreeMap<String, ScreenHashes>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ScreenHashes {
    dhash: String,
    palette: String,
}

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(BASELINE_JSON)
}

/// dHash of an already decoded image.
///
/// `FilterType::Triangle` is used instead of nearest-neighbour downsampling so
/// single glyph pixels cannot dominate a 9x8 cell; that keeps the hash stable
/// when Qt or font hinting changes slightly while still catching real layout
/// and spacing regressions.
fn dhash_image(image: &DynamicImage) -> u64 {
    let small: GrayImage = image.resize_exact(9, 8, FilterType::Triangle).to_luma8();
    let mut hash = 0u64;
    let mut bit = 0;
    for y in 0..8u32 {
        for x in 0..8u32 {
            let left = small.get_pixel(x, y)[0];
            let right = small.get_pixel(x + 1, y)[0];
            if left > right {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

fn dhash_64(path: &Path) -> Result<u64, String> {
    let image = image::open(path).map_err(|e| format!("decode {}: {e}", path.display()))?;
    Ok(dhash_image(&image))
}

/// Deterministic 64-bit mixing used to fold palette buckets into one hash.
fn splitmix64(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// 64-bit palette fingerprint.
///
/// The image is quantised to 4 bits per channel (4096 buckets). Every bucket
/// covering at least `PALETTE_DIVISOR` pixels contributes a mixed constant to
/// the result, so changing a surface or accent colour flips roughly half the
/// bits. Fonts only move a few antialiased pixels between buckets, and those
/// buckets stay below the coverage threshold.
fn palette_hash_image(image: &DynamicImage) -> u64 {
    let rgb = image.to_rgb8();
    let total_pixels = u64::from(rgb.width()) * u64::from(rgb.height());
    let min_count = total_pixels.div_ceil(PALETTE_DIVISOR);

    let mut counts = vec![0u32; 4096];
    for pixel in rgb.pixels() {
        let [r, g, b] = pixel.0;
        let bin = (usize::from(r >> 4) << 8) | (usize::from(g >> 4) << 4) | usize::from(b >> 4);
        counts[bin] = counts[bin].saturating_add(1);
    }

    let mut hash = 0u64;
    for (bin, count) in counts.iter().enumerate() {
        if u64::from(*count) >= min_count {
            hash ^= splitmix64(bin as u64);
        }
    }
    hash
}

fn palette_hash_64(path: &Path) -> Result<u64, String> {
    let image = image::open(path).map_err(|e| format!("decode {}: {e}", path.display()))?;
    Ok(palette_hash_image(&image))
}

/// Parse a 16-character hexadecimal dHash, rejecting anything that could hide
/// a truncated or mis-formatted baseline entry.
fn parse_hash(text: &str) -> Result<u64, String> {
    if text.len() != 16 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("invalid 64-bit hex hash '{text}'"));
    }
    u64::from_str_radix(text, 16).map_err(|e| format!("parse hash '{text}': {e}"))
}

fn format_hash(hash: u64) -> String {
    format!("{hash:016x}")
}

fn load_baseline() -> Baseline {
    let path = baseline_path();
    let text = fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "read visual baseline {}: {e}\n\
             Create it with UPDATE_VISUAL_BASELINES=1 ... -- --ignored",
            path.display()
        )
    });
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("parse visual baseline {}: {e}", path.display()))
}

fn save_baseline(baseline: &Baseline) -> Result<(), String> {
    let path = baseline_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let mut json =
        serde_json::to_string_pretty(baseline).map_err(|e| format!("serialize baseline: {e}"))?;
    json.push('\n');
    fs::write(&path, json).map_err(|e| format!("write {}: {e}", path.display()))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "aibox-theme-visual-{prefix}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time")
                .as_nanos()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn theme_fixtures() -> Vec<PathBuf> {
    let fixtures_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../aibox-core/tests/fixtures/themes");
    let mut paths: Vec<PathBuf> = fs::read_dir(&fixtures_dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", fixtures_dir.display()))
        .map(|entry| entry.expect("dir entry").path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("toml"))
        .collect();
    paths.sort();
    assert_eq!(
        paths.len(),
        EXPECTED_THEME_COUNT,
        "expected {EXPECTED_THEME_COUNT} Omarchy theme fixtures in {}",
        fixtures_dir.display()
    );
    paths
}

/// Mirror the theme_matrix setup: each render receives a private directory
/// holding a `colors.toml`.
fn prepare_theme_dir(fixtures_dir: &Path, root: &Path, theme_name: &str) -> PathBuf {
    let fixture = fixtures_dir.join(format!("{theme_name}.toml"));
    let toml_text = fs::read_to_string(&fixture)
        .unwrap_or_else(|e| panic!("read fixture {}: {e}", fixture.display()));
    let theme_dir = root.join(theme_name);
    let colors_dir = theme_dir.join("theme");
    fs::create_dir_all(&colors_dir).expect("create theme subdir");
    fs::write(colors_dir.join("colors.toml"), toml_text).expect("write colors.toml");
    theme_dir
}

fn render_screens(theme_dir: &Path, out_dir: &Path) -> Result<(), String> {
    let c_theme = CString::new(theme_dir.to_string_lossy().as_ref())
        .map_err(|e| format!("theme path CString: {e}"))?;
    let c_out = CString::new(out_dir.to_string_lossy().as_ref())
        .map_err(|e| format!("output path CString: {e}"))?;
    let mut buf = vec![0u8; 8192];
    let rc = unsafe {
        aibox_test_render_theme_matrix(
            c_theme.as_ptr(),
            c_out.as_ptr(),
            buf.as_mut_ptr() as *mut c_char,
            buf.len() as c_int,
        )
    };
    if rc != 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        return Err(String::from_utf8_lossy(&buf[..end]).into_owned());
    }
    for screen in SCREENS {
        let path = out_dir.join(format!("{screen}.png"));
        if !path.exists() {
            return Err(format!("missing rendered screenshot {}", path.display()));
        }
    }
    Ok(())
}

fn screen_hashes(out_dir: &Path) -> Result<BTreeMap<String, ScreenHashes>, String> {
    let mut hashes = BTreeMap::new();
    for screen in SCREENS {
        let path = out_dir.join(format!("{screen}.png"));
        let dhash = dhash_64(&path).map_err(|e| format!("{screen}: {e}"))?;
        let palette = palette_hash_64(&path).map_err(|e| format!("{screen}: {e}"))?;
        hashes.insert(
            (*screen).to_string(),
            ScreenHashes {
                dhash: format_hash(dhash),
                palette: format_hash(palette),
            },
        );
    }
    Ok(hashes)
}

fn hash_distance(
    theme_name: &str,
    screen: &str,
    field: &str,
    expected_hex: &str,
    actual_hex: &str,
    mismatches: &mut Vec<String>,
) {
    let expected = match parse_hash(expected_hex) {
        Ok(hash) => hash,
        Err(e) => {
            mismatches.push(format!("{theme_name}/{screen}/{field}: {e}"));
            return;
        }
    };
    let actual = parse_hash(actual_hex)
        .unwrap_or_else(|e| panic!("internal {field} hash format for {theme_name}/{screen}: {e}"));
    let distance = (expected ^ actual).count_ones();
    if distance > HAMMING_TOLERANCE {
        mismatches.push(format!(
            "{theme_name}/{screen} {field}: hamming distance {distance} > {HAMMING_TOLERANCE} \
             (baseline {expected_hex}, actual {actual_hex})"
        ));
    }
}

fn compare_screens(
    theme_name: &str,
    actual: &BTreeMap<String, ScreenHashes>,
    baseline: &Baseline,
    mismatches: &mut Vec<String>,
) -> usize {
    let Some(expected_screens) = baseline.get(theme_name) else {
        mismatches.push(format!("{theme_name}: missing from baseline"));
        return 0;
    };

    let mut compared = 0;
    for (screen, actual_hashes) in actual {
        let Some(expected_hashes) = expected_screens.get(screen) else {
            mismatches.push(format!("{theme_name}/{screen}: missing from baseline"));
            continue;
        };
        hash_distance(
            theme_name,
            screen,
            "dhash",
            &expected_hashes.dhash,
            &actual_hashes.dhash,
            mismatches,
        );
        hash_distance(
            theme_name,
            screen,
            "palette",
            &expected_hashes.palette,
            &actual_hashes.palette,
            mismatches,
        );
        compared += 1;
    }
    compared
}

#[test]
#[ignore = "slow visual regression over all 23 themes; run explicitly or in a scheduled CI job"]
fn theme_screens_match_visual_baseline() {
    let _ = aibox_app::ensure_cxx_qt_linked();
    unsafe { aibox_test_init_gui_app() };

    let fixtures = theme_fixtures();
    let fixtures_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../aibox-core/tests/fixtures/themes");
    let update = std::env::var("UPDATE_VISUAL_BASELINES").as_deref() == Ok("1");
    let baseline = if update {
        Baseline::new()
    } else {
        load_baseline()
    };

    let tmp_root = TempDir::new("all");
    let mut actual: Baseline = Baseline::new();
    let mut mismatches = Vec::new();
    let mut compared = 0;

    for fixture in &fixtures {
        let theme_name = fixture
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_else(|| panic!("non-UTF-8 fixture name {}", fixture.display()));
        let theme_dir = prepare_theme_dir(&fixtures_dir, &tmp_root.0, theme_name);

        // Two independent renders must agree bit-for-bit. This keeps a
        // non-deterministic screenshot (animation, clock, random data) from
        // ever becoming an accepted baseline.
        let first_dir = theme_dir.join("render-a");
        let second_dir = theme_dir.join("render-b");
        render_screens(&theme_dir, &first_dir)
            .unwrap_or_else(|e| panic!("render {theme_name} (pass 1): {e}"));
        render_screens(&theme_dir, &second_dir)
            .unwrap_or_else(|e| panic!("render {theme_name} (pass 2): {e}"));

        let first =
            screen_hashes(&first_dir).unwrap_or_else(|e| panic!("hash {theme_name} (pass 1): {e}"));
        let second = screen_hashes(&second_dir)
            .unwrap_or_else(|e| panic!("hash {theme_name} (pass 2): {e}"));

        if first != second {
            let diff: Vec<String> = SCREENS
                .iter()
                .filter(|screen| first.get(**screen) != second.get(**screen))
                .map(|screen| {
                    format!(
                        "{screen} (first {:?}, second {:?})",
                        first.get(*screen),
                        second.get(*screen)
                    )
                })
                .collect();
            panic!(
                "non-deterministic render for {theme_name}: {}\n\
                 Disable animations or remove time/random data before trusting hashes.",
                diff.join(", ")
            );
        }

        if !update {
            compared += compare_screens(theme_name, &first, &baseline, &mut mismatches);
        }
        actual.insert(theme_name.to_string(), first);
    }

    unsafe { aibox_test_shutdown_gui_app() };

    if update {
        save_baseline(&actual).unwrap_or_else(|e| panic!("save visual baseline: {e}"));
        println!(
            "updated {} themes x {} screens in {}",
            actual.len(),
            SCREENS.len(),
            baseline_path().display()
        );
        return;
    }

    if !mismatches.is_empty() {
        panic!(
            "visual regression in {} theme screenshot(s):\n  {}\n\
             If the change is intentional, refresh the baseline with \
             UPDATE_VISUAL_BASELINES=1 ... -- --ignored and rerun without it.",
            mismatches.len(),
            mismatches.join("\n  ")
        );
    }

    println!(
        "visual regression ok: {compared} screenshots matched within \
         {HAMMING_TOLERANCE} bit(s) of 64"
    );
}

#[test]
fn dhash_distinguishes_layout_changes() {
    let solid = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        90,
        80,
        image::Rgb([24, 26, 32]),
    ));
    let mut striped = image::RgbImage::from_pixel(90, 80, image::Rgb([24, 26, 32]));
    for y in 0..80 {
        for x in 40..50 {
            striped.put_pixel(x, y, image::Rgb([220, 224, 232]));
        }
    }
    let striped = DynamicImage::ImageRgb8(striped);

    assert_eq!(dhash_image(&solid), dhash_image(&solid));
    assert_ne!(
        dhash_image(&solid),
        dhash_image(&striped),
        "a vertical block must change the horizontal gradient hash"
    );
}

#[test]
fn palette_hash_distinguishes_hue_changes() {
    let mut blue = image::RgbImage::from_pixel(100, 100, image::Rgb([18, 18, 24]));
    for y in 0..50 {
        for x in 0..50 {
            blue.put_pixel(x, y, image::Rgb([122, 162, 247]));
        }
    }
    let blue = DynamicImage::ImageRgb8(blue);

    let mut pink = image::RgbImage::from_pixel(100, 100, image::Rgb([18, 18, 24]));
    for y in 0..50 {
        for x in 0..50 {
            pink.put_pixel(x, y, image::Rgb([247, 122, 162]));
        }
    }
    let pink = DynamicImage::ImageRgb8(pink);

    let blue_hash = palette_hash_image(&blue);
    assert_eq!(blue_hash, palette_hash_image(&blue));
    assert_ne!(
        blue_hash,
        palette_hash_image(&pink),
        "a hue swap in a large accent area must change the palette hash"
    );
    assert!(
        (blue_hash ^ palette_hash_image(&pink)).count_ones() > HAMMING_TOLERANCE,
        "palette mismatches must exceed the tolerance"
    );
}
