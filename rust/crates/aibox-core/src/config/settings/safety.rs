//! Safety, watchdog, lifecycle, recording, diff-exclude, and appearance settings.

use crate::config::error::ConfigError;
use crate::config::model::Config;

const MIN_AUTO_SNAPSHOT_KEEP_COUNT: i32 = 1;
const MAX_AUTO_SNAPSHOT_KEEP_COUNT: i32 = 50;
const MIN_WATCHDOG_DISK_WARN_PERCENT: i32 = 50;
const MAX_WATCHDOG_DISK_WARN_PERCENT: i32 = 98;
const MAX_WATCHDOG_DISK_CRITICAL_PERCENT: i32 = 99;
const MAX_IDLE_STOP_MINUTES: i32 = 1440;
const MIN_STALE_DAYS: i32 = 1;
const MAX_STALE_DAYS: i32 = 3650;

pub fn save_auto_snapshot_settings(
    config: &Config,
    is_enabled: bool,
    keep_count: i32,
) -> Result<Config, ConfigError> {
    if !(MIN_AUTO_SNAPSHOT_KEEP_COUNT..=MAX_AUTO_SNAPSHOT_KEEP_COUNT).contains(&keep_count) {
        return Err(ConfigError::invalid(
            "autoSnapshotKeep",
            "Auto-snapshot retention must be between 1 and 50.",
        ));
    }
    let mut next = config.clone();
    next.auto_snapshot_enabled = is_enabled;
    next.auto_snapshot_keep = keep_count;
    Ok(next)
}

pub fn save_watchdog_settings(
    config: &Config,
    is_enabled: bool,
    disk_warn_percent: i32,
    disk_critical_percent: i32,
    should_auto_stop: bool,
) -> Result<Config, ConfigError> {
    if !(MIN_WATCHDOG_DISK_WARN_PERCENT..=MAX_WATCHDOG_DISK_WARN_PERCENT)
        .contains(&disk_warn_percent)
    {
        return Err(ConfigError::invalid(
            "watchdogDiskWarn",
            "Disk warning threshold must be between 50% and 98%.",
        ));
    }
    if disk_critical_percent <= disk_warn_percent
        || disk_critical_percent > MAX_WATCHDOG_DISK_CRITICAL_PERCENT
    {
        return Err(ConfigError::invalid(
            "watchdogDiskCritical",
            "Disk critical threshold must be higher than the warning threshold (up to 99%).",
        ));
    }
    let mut next = config.clone();
    next.watchdog_enabled = is_enabled;
    next.watchdog_disk_warn = disk_warn_percent;
    next.watchdog_disk_critical = disk_critical_percent;
    next.watchdog_auto_stop = should_auto_stop;
    Ok(next)
}

pub fn stale_day_options() -> Vec<i32> {
    vec![7, 14, 30, 60, 90, 180]
}

pub fn save_idle_stop_settings(config: &Config, idle_minutes: i32) -> Result<Config, ConfigError> {
    if !(0..=MAX_IDLE_STOP_MINUTES).contains(&idle_minutes) {
        return Err(ConfigError::invalid(
            "idleStopMinutes",
            "Idle auto-stop timeout must be between 0 (off) and 1440 minutes.",
        ));
    }
    let mut next = config.clone();
    next.idle_stop_minutes = idle_minutes;
    Ok(next)
}

pub fn save_stale_settings(config: &Config, stale_days: i32) -> Result<Config, ConfigError> {
    if !(MIN_STALE_DAYS..=MAX_STALE_DAYS).contains(&stale_days) {
        return Err(ConfigError::invalid(
            "staleDays",
            "Stale threshold must be between 1 and 3650 days.",
        ));
    }
    let mut next = config.clone();
    next.stale_days = stale_days;
    Ok(next)
}

pub fn save_session_recording_settings(config: &Config, is_enabled: bool) -> Config {
    let mut next = config.clone();
    next.record_sessions = is_enabled;
    next
}

pub fn save_appearance_settings(
    config: &Config,
    mode_override: &str,
    high_contrast: bool,
    reduce_motion: bool,
) -> Result<Config, ConfigError> {
    let normalized = mode_override.trim().to_ascii_lowercase();
    if !matches!(normalized.as_str(), "auto" | "light" | "dark") {
        return Err(ConfigError::invalid(
            "themeModeOverride",
            "Theme mode override must be auto, light, or dark.",
        ));
    }
    let mut next = config.clone();
    next.theme_mode_override = normalized;
    next.high_contrast = high_contrast;
    next.reduce_motion = reduce_motion;
    Ok(next)
}

pub fn parse_diff_excludes(raw_text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw_text.split([',', ';', '\r', '\n']) {
        let clean = part.trim();
        if !clean.is_empty() && !out.iter().any(|existing| existing == clean) {
            out.push(clean.to_string());
        }
    }
    out
}

/// Rejects exclude patterns that could reach outside the workspace.
pub fn validate_diff_exclude_pattern(pattern: &str) -> Result<(), String> {
    if pattern.chars().any(char::is_control) {
        return Err(format!(
            "Diff exclude '{pattern}' must not contain control characters."
        ));
    }
    if pattern.starts_with('/') {
        return Err(format!(
            "Diff exclude '{pattern}' must be relative to the workspace."
        ));
    }
    if pattern.split('/').any(|segment| segment == "..") {
        return Err(format!(
            "Diff exclude '{pattern}' must not leave the workspace with '..'."
        ));
    }
    Ok(())
}

/// Splits and deduplicates excludes, then rejects unsafe patterns instead of
/// dropping them silently.
pub fn validate_diff_excludes(raw_text: &str) -> Result<Vec<String>, String> {
    let excludes = parse_diff_excludes(raw_text);
    for pattern in &excludes {
        validate_diff_exclude_pattern(pattern)?;
    }
    Ok(excludes)
}

pub fn save_diff_excludes(config: &Config, raw_excludes: &str) -> Result<Config, ConfigError> {
    let mut next = config.clone();
    next.diff_excludes = validate_diff_excludes(raw_excludes)
        .map_err(|message| ConfigError::invalid("diffExcludes", message))?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_snapshot_watchdog_idle_stale_and_recording_settings_validate() {
        let cfg = Config::new_defaults("/tmp/ws", "/tmp/os");

        assert!(save_auto_snapshot_settings(&cfg, true, 0).is_err());
        assert!(save_auto_snapshot_settings(&cfg, true, 51).is_err());
        let snap = save_auto_snapshot_settings(&cfg, false, 10).expect("snap");
        assert!(!snap.auto_snapshot_enabled);
        assert_eq!(snap.auto_snapshot_keep, 10);

        assert!(save_watchdog_settings(&cfg, true, 49, 95, false).is_err());
        assert!(save_watchdog_settings(&cfg, true, 99, 100, false).is_err());
        assert!(save_watchdog_settings(&cfg, true, 80, 80, false).is_err());
        assert!(save_watchdog_settings(&cfg, true, 80, 100, false).is_err());
        let wd = save_watchdog_settings(&cfg, false, 75, 95, true).expect("wd");
        assert!(!wd.watchdog_enabled);
        assert_eq!(wd.watchdog_disk_warn, 75);
        assert_eq!(wd.watchdog_disk_critical, 95);
        assert!(wd.watchdog_auto_stop);

        assert!(save_idle_stop_settings(&cfg, -1).is_err());
        assert!(save_idle_stop_settings(&cfg, 1441).is_err());
        let idle = save_idle_stop_settings(&cfg, 45).expect("idle");
        assert_eq!(idle.idle_stop_minutes, 45);

        assert_eq!(stale_day_options(), vec![7, 14, 30, 60, 90, 180]);
        assert!(save_stale_settings(&cfg, 0).is_err());
        assert!(save_stale_settings(&cfg, 3651).is_err());
        let stale = save_stale_settings(&cfg, 90).expect("stale");
        assert_eq!(stale.stale_days, 90);

        let rec = save_session_recording_settings(&cfg, true);
        assert!(rec.record_sessions);

        let exc = save_diff_excludes(&cfg, "*.log, .git;\nnode_modules\n*.log").expect("excludes");
        assert_eq!(exc.diff_excludes, vec!["*.log", ".git", "node_modules"]);
    }

    #[test]
    fn diff_excludes_reject_absolute_traversal_and_control_patterns() {
        let safe = validate_diff_excludes("node_modules/, *.log, build/, node_modules/")
            .expect("safe patterns");
        assert_eq!(safe, vec!["node_modules/", "*.log", "build/"]);

        for (raw, expected) in [
            ("/etc", "must be relative to the workspace"),
            ("../outside", "must not leave the workspace"),
            ("cache/../../etc", "must not leave the workspace"),
            ("bad\u{7}name", "must not contain control characters"),
        ] {
            let err = validate_diff_excludes(raw).expect_err("unsafe pattern accepted");
            assert!(
                err.contains(expected),
                "unexpected message for '{raw}': {err}"
            );
        }

        // Names that merely contain dots stay valid.
        assert!(validate_diff_exclude_pattern("a..b/c").is_ok());
        assert!(validate_diff_exclude_pattern("./build").is_ok());
    }

    #[test]
    fn save_diff_excludes_returns_typed_errors_instead_of_dropping_patterns() {
        let cfg = Config::new_defaults("/tmp/ws", "/tmp/os");

        let err = save_diff_excludes(&cfg, "node_modules/, /etc/passwd").expect_err("absolute");
        assert_eq!(
            err.to_string(),
            "Diff exclude '/etc/passwd' must be relative to the workspace."
        );

        let saved = save_diff_excludes(&cfg, "").expect("empty list is valid");
        assert!(saved.diff_excludes.is_empty());
    }
}
