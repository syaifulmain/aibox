//! Size string parsing and resource option validation.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

/// Lower bound for a CPU core count in an option list.
pub const MIN_CPU_OPTIONS_CORES: i32 = 1;
/// Upper bound for a CPU core count in an option list.
pub const MAX_CPU_OPTIONS_CORES: i32 = 1024;

/// Largest size a single spec may describe (64 TiB). Larger values are
/// rejected instead of saturating the `i64` conversion, because a quota or
/// limit that silently truncates is worse than a rejected input.
pub const MAX_SIZE_BYTES: i64 = 64 * 1024 * 1024 * 1024 * 1024;

fn size_parse_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^\s*(\d+(?:\.\d+)?)\s*(TiB|TB|GiB|GB|MiB|MB|KiB|KB|B)?\s*$")
            .expect("valid size parse regex")
    })
}

fn size_option_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^\d+(?:\.\d+)?(?:GiB|MiB|TiB|GB|MB|TB)$").expect("valid size option regex")
    })
}

/// Parses a human-readable byte size (e.g. `"1.5 GiB"`, `"100"` -> MiB).
/// Returns `0` for invalid or non-positive inputs.
///
/// ```
/// use aibox_core::util::size::parse_size_bytes;
///
/// assert_eq!(parse_size_bytes("1.5GiB"), 1_610_612_736);
/// assert_eq!(parse_size_bytes("2 MB"), 2 * 1024 * 1024);
/// assert_eq!(parse_size_bytes("nonsense"), 0);
/// ```
pub fn parse_size_bytes(size_text: &str) -> i64 {
    let Some(captures) = size_parse_regex().captures(size_text) else {
        return 0;
    };
    let Ok(value) = captures[1].parse::<f64>() else {
        return 0;
    };
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }

    let unit = captures
        .get(2)
        .map(|unit_match| unit_match.as_str().to_ascii_uppercase())
        .unwrap_or_default();
    let scale = match unit.as_str() {
        "KIB" | "KB" => 1024.0,
        "MIB" | "MB" | "" => 1024.0 * 1024.0,
        "GIB" | "GB" => 1024.0 * 1024.0 * 1024.0,
        "TIB" | "TB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };

    let bytes = (value * scale).round();
    if !bytes.is_finite() || bytes > MAX_SIZE_BYTES as f64 {
        return 0;
    }
    bytes as i64
}

/// True for a size spec the settings and create paths both accept.
fn is_valid_size_spec(value: &str) -> bool {
    if !size_option_regex().is_match(value) {
        return false;
    }
    let bytes = parse_size_bytes(value);
    bytes > 0 && bytes <= MAX_SIZE_BYTES
}

/// Validates and deduplicates size option strings (case-insensitively).
pub fn validated_size_options(values: &[String]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for raw in values {
        let value = raw.trim();
        if value.is_empty() || !is_valid_size_spec(value) {
            continue;
        }
        if !result
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(value))
        {
            result.push(value.to_string());
        }
    }
    result
}

/// Validates and canonicalizes swap choices: `Off`, `Host`, or a size spec.
///
/// Boolean aliases are mapped to the UI labels so the configuration stays
/// readable. Duplicates are removed case-insensitively.
pub fn validated_swap_options(values: &[String]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for raw in values {
        let value = raw.trim();
        if value.is_empty() {
            continue;
        }
        let canonical = if value.eq_ignore_ascii_case("off")
            || value.eq_ignore_ascii_case("false")
            || value == "0"
        {
            "Off".to_string()
        } else if value.eq_ignore_ascii_case("host")
            || value.eq_ignore_ascii_case("default")
            || value.eq_ignore_ascii_case("true")
        {
            "Host".to_string()
        } else if is_valid_size_spec(value) {
            value.to_string()
        } else {
            continue;
        };
        if !result
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&canonical))
        {
            result.push(canonical);
        }
    }
    result
}

/// Convenience wrapper for FFI callers passing a JSON-encoded array of CPU options.
pub fn validated_cpu_options_json(json_array: &str) -> Vec<i32> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(json_array) else {
        return Vec::new();
    };
    validated_cpu_options(&items)
}

/// Validates and deduplicates CPU core counts in `[1, 1024]` from JSON values.
pub fn validated_cpu_options(values: &[Value]) -> Vec<i32> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for raw in values {
        let parsed = match raw {
            Value::Number(number) => number
                .as_i64()
                .or_else(|| number.as_f64().map(|f| f.round() as i64))
                .and_then(|v| i32::try_from(v).ok()),
            Value::String(text) => text.trim().parse::<i32>().ok(),
            _ => None,
        };
        let Some(cores) = parsed else {
            continue;
        };
        if !(MIN_CPU_OPTIONS_CORES..=MAX_CPU_OPTIONS_CORES).contains(&cores) || !seen.insert(cores)
        {
            continue;
        }
        result.push(cores);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_size_handles_units_and_defaults() {
        assert_eq!(parse_size_bytes(""), 0);
        assert_eq!(parse_size_bytes("0"), 0);
        assert_eq!(parse_size_bytes("-5GiB"), 0);
        assert_eq!(parse_size_bytes("100"), 100 * 1024 * 1024);
        assert_eq!(parse_size_bytes(" 1.5 GiB "), 1_610_612_736);
        assert_eq!(parse_size_bytes("0.5 B"), 1);
    }

    #[test]
    fn parse_size_rejects_values_above_the_cap_and_non_finite() {
        assert_eq!(parse_size_bytes("64TiB"), MAX_SIZE_BYTES);
        assert_eq!(parse_size_bytes("65TiB"), 0);
        assert_eq!(parse_size_bytes("999999TiB"), 0);
        assert_eq!(parse_size_bytes("inf"), 0);
        assert_eq!(parse_size_bytes("NaN"), 0);
        assert_eq!(parse_size_bytes(&format!("{}TiB", u64::MAX)), 0);
        assert_eq!(parse_size_bytes(&"9".repeat(40)), 0);
    }

    #[test]
    fn validated_size_options_drop_specs_above_the_cap() {
        let sizes = vec![
            "35GiB".to_string(),
            "100000TiB".to_string(),
            "512MiB".to_string(),
        ];
        assert_eq!(validated_size_options(&sizes), vec!["35GiB", "512MiB"]);
        assert_eq!(
            validated_swap_options(&["128TiB".to_string(), "4GiB".to_string()]),
            vec!["4GiB"]
        );
    }

    #[test]
    fn validated_swap_options_canonicalize_and_deduplicate() {
        let values = vec![
            "false".to_string(),
            "Off".to_string(),
            "true".to_string(),
            "Host".to_string(),
            "4GiB".to_string(),
            "4gib".to_string(),
            "bogus".to_string(),
        ];
        assert_eq!(validated_swap_options(&values), vec!["Off", "Host", "4GiB"]);
        assert_eq!(
            validated_swap_options(&["0".to_string()]),
            vec!["Off".to_string()]
        );
    }

    #[test]
    fn validated_options_filter_and_deduplicate() {
        let sizes = vec![
            "10GiB".into(),
            " 20gb ".into(),
            "10gib".into(),
            "512KiB".into(),
            "abc".into(),
        ];
        assert_eq!(validated_size_options(&sizes), vec!["10GiB", "20gb"]);

        let cpus = vec![
            json!(1),
            json!(0),
            json!(1025),
            json!(" 8 "),
            json!("abc"),
            json!(true),
            json!(null),
        ];
        assert_eq!(validated_cpu_options(&cpus), vec![1, 8]);
    }
}
