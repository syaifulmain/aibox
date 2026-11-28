//! Auto-snapshot naming, interval checks, pruning, and shell snippet generation.

use std::collections::{BTreeSet, HashSet};

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, TimeZone};

use crate::snapshot::workspace::{
    workspace_delete_snapshot_snippet, workspace_snapshot_dir, workspace_snapshot_snippet,
    workspace_unchanged_since_last_snapshot,
};
use crate::util::shell::shell_quote;

/// Returns `true` if `snapshot_name` uses the `auto-` prefix.
pub fn is_auto_snapshot_name(snapshot_name: &str) -> bool {
    snapshot_name.starts_with("auto-")
}

/// Parses `auto-yyyyMMdd-HHmmss` in local time, matching `QDateTime::fromString(..., "yyyyMMdd-HHmmss")`.
pub fn parse_auto_snapshot_timestamp(snapshot_name: &str) -> Option<DateTime<Local>> {
    if !is_auto_snapshot_name(snapshot_name) {
        return None;
    }
    let ts = &snapshot_name[5..];
    let ndt = NaiveDateTime::parse_from_str(ts, "%Y%m%d-%H%M%S").ok()?;
    Local
        .from_local_datetime(&ndt)
        .earliest()
        .or_else(|| Local.from_local_datetime(&ndt).latest())
}

/// Formats a parsed auto-snapshot timestamp as `Qt::ISODate` (local time, no offset) or empty.
pub fn parse_auto_snapshot_timestamp_iso(snapshot_name: &str) -> String {
    match parse_auto_snapshot_timestamp(snapshot_name) {
        Some(dt) => dt.format("%Y-%m-%dT%H:%M:%S").to_string(),
        None => String::new(),
    }
}

/// Returns `Some(unix_epoch_seconds)` if `snapshot_name` has a valid auto-snapshot timestamp.
pub fn parse_auto_snapshot_timestamp_epoch(snapshot_name: &str) -> Option<i64> {
    parse_auto_snapshot_timestamp(snapshot_name).map(|dt| dt.timestamp())
}

/// Returns `true` when no valid auto-snapshot exists or the newest is at least `min_interval_seconds` old.
pub fn should_create_auto_snapshot(
    snapshots: &[String],
    now_epoch: i64,
    min_interval_seconds: i64,
) -> bool {
    let mut newest: Option<i64> = None;
    for snap in snapshots {
        if let Some(dt) = parse_auto_snapshot_timestamp(snap) {
            let epoch = dt.timestamp();
            if newest.is_none_or(|n| epoch > n) {
                newest = Some(epoch);
            }
        }
    }
    match newest {
        None => true,
        Some(n) => (now_epoch - n) >= min_interval_seconds.max(0),
    }
}

/// Returns oldest `auto-*` snapshot names to prune so at most `keep_count` remain.
pub fn auto_snapshots_to_prune(snapshots: &[String], keep_count: i32) -> Vec<String> {
    let mut autos: Vec<(i64, String)> = snapshots
        .iter()
        .filter(|s| is_auto_snapshot_name(s))
        .map(|s| {
            let epoch = parse_auto_snapshot_timestamp(s)
                .map(|dt| dt.timestamp())
                .unwrap_or(0);
            (epoch, s.clone())
        })
        .collect();

    let keep = keep_count.max(0) as usize;
    if autos.len() <= keep {
        return Vec::new();
    }

    autos.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let drop_count = autos.len() - keep;
    autos.into_iter().take(drop_count).map(|(_, n)| n).collect()
}

/// Tiered retention policy for auto-snapshots (recent + daily + weekly buckets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Always keep the N newest auto-snapshots regardless of age.
    pub keep_recent: usize,
    /// Keep 1 auto-snapshot per calendar day for up to `keep_daily` distinct days.
    pub keep_daily: usize,
    /// Keep 1 auto-snapshot per ISO week for up to `keep_weekly` distinct weeks.
    pub keep_weekly: usize,
}

impl RetentionPolicy {
    /// Builds a policy keeping `keep_recent` recent, `7` daily, and `4` weekly snapshots.
    pub fn tiered(keep_recent: i32) -> Self {
        Self {
            keep_recent: keep_recent.max(0) as usize,
            keep_daily: 7,
            keep_weekly: 4,
        }
    }
}

/// Returns oldest `auto-*` snapshot names to prune under a tiered recent/daily/weekly policy.
///
/// Manual snapshots (without `auto-` prefix) are never pruned. For each day/week bucket within
/// the retention window, the newest snapshot in that bucket is kept.
pub fn auto_snapshots_to_prune_tiered(
    snapshots: &[String],
    policy: RetentionPolicy,
    now_epoch: i64,
) -> Vec<String> {
    let mut autos: Vec<(i64, Option<DateTime<Local>>, String)> = snapshots
        .iter()
        .filter(|s| is_auto_snapshot_name(s))
        .map(|s| {
            let dt = parse_auto_snapshot_timestamp(s);
            let epoch = dt.map(|d| d.timestamp()).unwrap_or(0);
            (epoch, dt, s.clone())
        })
        .collect();

    if autos.is_empty() {
        return Vec::new();
    }

    // Sort newest-first so we greedily keep the latest snapshot in each bucket.
    autos.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.2.cmp(&a.2)));

    let now_dt = Local
        .timestamp_opt(now_epoch, 0)
        .earliest()
        .unwrap_or_else(Local::now);
    let today = now_dt.date_naive();

    let mut kept: HashSet<String> = HashSet::new();
    let mut daily_buckets: BTreeSet<NaiveDate> = BTreeSet::new();
    let mut weekly_buckets: BTreeSet<(i32, u32)> = BTreeSet::new();

    for (idx, (_epoch, dt_opt, name)) in autos.iter().enumerate() {
        if idx < policy.keep_recent {
            kept.insert(name.clone());
            continue;
        }
        let Some(dt) = dt_opt else {
            continue;
        };
        let date = dt.date_naive();
        let age_days = (today - date).num_days();
        if age_days < 0 {
            // Future-dated snapshots are kept so clock skew never triggers deletion.
            kept.insert(name.clone());
            continue;
        }
        let mut keep_this = false;
        if policy.keep_daily > 0
            && (age_days as usize) < policy.keep_daily
            && !daily_buckets.contains(&date)
            && daily_buckets.len() < policy.keep_daily
        {
            daily_buckets.insert(date);
            keep_this = true;
        }
        let iso_week = date.iso_week();
        let week_key = (iso_week.year(), iso_week.week());
        let age_weeks = (age_days / 7) as usize;
        if policy.keep_weekly > 0
            && age_weeks < policy.keep_weekly
            && !weekly_buckets.contains(&week_key)
            && weekly_buckets.len() < policy.keep_weekly
        {
            weekly_buckets.insert(week_key);
            keep_this = true;
        }
        if keep_this {
            kept.insert(name.clone());
        }
    }

    // Return pruned names oldest-first, matching `auto_snapshots_to_prune`.
    autos
        .into_iter()
        .rev()
        .filter(|(_, _, name)| !kept.contains(name))
        .map(|(_, _, name)| name)
        .collect()
}

/// Builds the shell snippet that creates an auto-snapshot and prunes older ones.
pub fn auto_snapshot_shell_snippet(
    name: &str,
    new_snap_name: &str,
    prune_names: &[String],
    workspace_path: &str,
    include_workspace: bool,
) -> String {
    if name.is_empty() || new_snap_name.is_empty() {
        return String::new();
    }
    let mut lines = Vec::new();
    lines.push(format!(
        "incus snapshot create {} {} >/dev/null 2>&1 || true",
        shell_quote(name),
        shell_quote(new_snap_name)
    ));

    let snap_dir = if include_workspace {
        workspace_snapshot_dir(workspace_path, name)
    } else {
        String::new()
    };
    if include_workspace && !snap_dir.is_empty() {
        let ws_snap = workspace_snapshot_snippet(workspace_path, &snap_dir, new_snap_name);
        if !ws_snap.is_empty() {
            let warn =
                format!("Warning: workspace auto-snapshot failed for {name}/{new_snap_name}");
            lines.push(format!(
                "(\n{ws_snap}\n) || echo {} >&2",
                shell_quote(&warn)
            ));
        }
    }
    for old_snap in prune_names {
        lines.push(format!(
            "incus snapshot delete {} {} >/dev/null 2>&1 || true",
            shell_quote(name),
            shell_quote(old_snap)
        ));
        if include_workspace && !snap_dir.is_empty() {
            lines.push(workspace_delete_snapshot_snippet(
                &format!("{snap_dir}/{old_snap}"),
                true,
            ));
        }
    }
    lines.join("\n")
}

pub const MIN_AUTO_SNAPSHOT_INTERVAL_SECS: i64 = 300;

#[derive(Debug, Clone, Copy)]
pub struct AutoSnapshotRequest<'a> {
    pub environment_name: &'a str,
    pub is_template: bool,
    pub is_auto_snapshot_enabled: bool,
    pub snapshots: &'a [String],
    pub workspace_path: &'a str,
    pub is_workspace_snapshot_enabled: bool,
    pub keep_count: i32,
    pub last_attempt_epoch: Option<i64>,
    pub now_epoch: i64,
    pub now_local_stamp: &'a str,
}

/// Pure decision logic for `Backend::buildAutoSnapshotIfNeeded`.
pub fn decide_auto_snapshot(request: &AutoSnapshotRequest<'_>) -> Option<String> {
    if request.environment_name.is_empty()
        || request.is_template
        || !request.is_auto_snapshot_enabled
    {
        return None;
    }
    if let Some(last) = request.last_attempt_epoch {
        if request.now_epoch - last < MIN_AUTO_SNAPSHOT_INTERVAL_SECS {
            return None;
        }
    }
    if !should_create_auto_snapshot(
        request.snapshots,
        request.now_epoch,
        MIN_AUTO_SNAPSHOT_INTERVAL_SECS,
    ) {
        return None;
    }
    if request.is_workspace_snapshot_enabled
        && workspace_unchanged_since_last_snapshot(
            request.workspace_path,
            request.environment_name,
            request.snapshots,
        )
    {
        return None;
    }
    let new_snap = format!("auto-{}", request.now_local_stamp);
    if request.snapshots.iter().any(|s| s == &new_snap) {
        return None;
    }
    let mut all_snaps = request.snapshots.to_vec();
    all_snaps.push(new_snap.clone());
    let prune_names = auto_snapshots_to_prune(&all_snaps, request.keep_count);
    Some(auto_snapshot_shell_snippet(
        request.environment_name,
        &new_snap,
        &prune_names,
        request.workspace_path,
        request.is_workspace_snapshot_enabled,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_snapshot_pruning_and_interval_match_qt_test() {
        assert!(is_auto_snapshot_name("auto-20261113-100000"));
        assert!(!is_auto_snapshot_name("snap-manual"));

        let snaps: Vec<String> = vec![
            "manual-initial",
            "auto-20261113-100000",
            "auto-20261113-101000",
            "before-refactor",
            "auto-20261113-102000",
            "auto-20261113-103000",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let prune = auto_snapshots_to_prune(&snaps, 2);
        assert_eq!(
            prune,
            vec![
                "auto-20261113-100000".to_string(),
                "auto-20261113-101000".to_string()
            ]
        );
        assert!(!prune.iter().any(|s| s == "manual-initial"));
        assert!(!prune.iter().any(|s| s == "before-refactor"));

        let newest = parse_auto_snapshot_timestamp("auto-20261113-103000")
            .expect("valid timestamp")
            .timestamp();
        assert!(!should_create_auto_snapshot(&snaps, newest + 120, 300));
        assert!(should_create_auto_snapshot(&snaps, newest + 300, 300));
        assert!(should_create_auto_snapshot(
            &["manual-only".to_string()],
            newest,
            300
        ));

        let snippet =
            auto_snapshot_shell_snippet("dev-box", "auto-20261113-103500", &prune, "", false);
        assert!(snippet.contains("incus snapshot create 'dev-box' 'auto-20261113-103500'"));
        assert!(snippet.contains("incus snapshot delete 'dev-box' 'auto-20261113-100000'"));
    }

    #[test]
    fn workspace_auto_snapshot_snippet_pairs_create_and_prune() {
        let ws = "/tmp/my workspaces/dev box";
        let prune = vec![
            "auto-20261113-090000".to_string(),
            "auto-20261113-100000".to_string(),
        ];
        let snippet =
            auto_snapshot_shell_snippet("dev-box", "auto-20261113-120000", &prune, ws, true);

        assert!(snippet.contains("incus snapshot create 'dev-box' 'auto-20261113-120000'"));
        assert!(snippet.contains(
            "btrfs subvolume snapshot -r '/tmp/my workspaces/dev box' '/tmp/my workspaces/.snapshots/dev-box/auto-20261113-120000'"
        ));
        assert!(snippet.contains("incus snapshot delete 'dev-box' 'auto-20261113-090000'"));
        assert!(snippet.contains(
            "btrfs subvolume delete '/tmp/my workspaces/.snapshots/dev-box/auto-20261113-090000'"
        ));
        assert!(snippet.contains(
            "btrfs subvolume delete '/tmp/my workspaces/.snapshots/dev-box/auto-20261113-100000'"
        ));
        assert!(snippet.contains("Warning: workspace auto-snapshot failed"));
    }

    struct FakeClock {
        epoch: i64,
    }

    impl FakeClock {
        fn new(epoch: i64) -> Self {
            Self { epoch }
        }
        fn advance(&mut self, secs: i64) -> i64 {
            self.epoch += secs;
            self.epoch
        }
        fn stamp(&self) -> String {
            Local
                .timestamp_opt(self.epoch, 0)
                .earliest()
                .expect("valid epoch")
                .format("%Y%m%d-%H%M%S")
                .to_string()
        }
    }

    #[test]
    fn min_interval_seconds_with_fake_clock() {
        let base_dt =
            NaiveDateTime::parse_from_str("20261113-100000", "%Y%m%d-%H%M%S").expect("valid dt");
        let base_epoch = Local
            .from_local_datetime(&base_dt)
            .earliest()
            .expect("local")
            .timestamp();
        let mut clock = FakeClock::new(base_epoch);
        let mut snaps = vec![format!("auto-{}", clock.stamp())];

        // 299s later: still within 300s interval
        let t1 = clock.advance(299);
        let stamp_t1 = clock.stamp();
        assert!(!should_create_auto_snapshot(&snaps, t1, 300));
        assert!(decide_auto_snapshot(&AutoSnapshotRequest {
            environment_name: "dev-box",
            is_template: false,
            is_auto_snapshot_enabled: true,
            snapshots: &snaps,
            workspace_path: "",
            is_workspace_snapshot_enabled: false,
            keep_count: 5,
            last_attempt_epoch: None,
            now_epoch: t1,
            now_local_stamp: &stamp_t1,
        })
        .is_none());

        // +1s (300s total): boundary reached -> allowed
        let t2 = clock.advance(1);
        let stamp_t2 = clock.stamp();
        assert!(should_create_auto_snapshot(&snaps, t2, 300));
        // Unless last_attempt_epoch was 60s ago
        assert!(decide_auto_snapshot(&AutoSnapshotRequest {
            environment_name: "dev-box",
            is_template: false,
            is_auto_snapshot_enabled: true,
            snapshots: &snaps,
            workspace_path: "",
            is_workspace_snapshot_enabled: false,
            keep_count: 5,
            last_attempt_epoch: Some(t2 - 60),
            now_epoch: t2,
            now_local_stamp: &stamp_t2,
        })
        .is_none());
        assert!(decide_auto_snapshot(&AutoSnapshotRequest {
            environment_name: "dev-box",
            is_template: false,
            is_auto_snapshot_enabled: true,
            snapshots: &snaps,
            workspace_path: "",
            is_workspace_snapshot_enabled: false,
            keep_count: 5,
            last_attempt_epoch: Some(t2 - 300),
            now_epoch: t2,
            now_local_stamp: &stamp_t2,
        })
        .is_some());

        // Negative or zero min_interval_seconds always allows creation
        assert!(should_create_auto_snapshot(&snaps, base_epoch, 0));
        assert!(should_create_auto_snapshot(&snaps, base_epoch, -10));

        // After adding the new snapshot, another 299s must elapse before the next one
        snaps.push(format!("auto-{}", clock.stamp()));
        let t3 = clock.advance(299);
        assert!(!should_create_auto_snapshot(&snaps, t3, 300));
        let t4 = clock.advance(1);
        assert!(should_create_auto_snapshot(&snaps, t4, 300));
    }

    #[test]
    fn tiered_retention_keeps_recent_daily_and_weekly_snapshots() {
        let now_dt =
            NaiveDateTime::parse_from_str("20261118-180000", "%Y%m%d-%H%M%S").expect("valid dt");
        let now_epoch = Local
            .from_local_datetime(&now_dt)
            .earliest()
            .expect("local")
            .timestamp();

        let snaps: Vec<String> = vec![
            "manual-keep",
            // Week -3 (21 days ago, outside 7-day daily window, inside 4-week weekly)
            "auto-20261028-090000",
            "auto-20261028-150000", // newer in same week -> kept as weekly
            // Day -2 (inside 7-day daily window): 2 on same day
            "auto-20261116-090000",
            "auto-20261116-170000", // newer on day -2 -> kept as daily
            // Day -1: 2 on same day
            "auto-20261117-080000",
            "auto-20261117-200000", // newer on day -1 -> kept as daily
            // Today: 2 recent
            "auto-20261118-100000",
            "auto-20261118-160000",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let policy = RetentionPolicy {
            keep_recent: 2,
            keep_daily: 7,
            keep_weekly: 4,
        };
        let prune = auto_snapshots_to_prune_tiered(&snaps, policy, now_epoch);
        assert_eq!(
            prune,
            vec![
                "auto-20261028-090000".to_string(),
                "auto-20261116-090000".to_string(),
                "auto-20261117-080000".to_string(),
            ]
        );
        assert!(!prune.iter().any(|s| s == "manual-keep"));
    }

    /// Deterministic xorshift so every generated prune case is reproducible.
    struct PruneRng(u64);

    impl PruneRng {
        fn new(seed: u64) -> Self {
            assert_ne!(seed, 0, "xorshift state must be non-zero");
            Self(seed)
        }

        fn next_u64(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, upper: usize) -> usize {
            assert!(upper > 0, "upper bound must be positive");
            (self.next_u64() % upper as u64) as usize
        }
    }

    fn fixed_local_epoch(stamp: &str) -> i64 {
        let naive = NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S").expect("valid stamp");
        Local
            .from_local_datetime(&naive)
            .earliest()
            .expect("local timestamp")
            .timestamp()
    }

    fn auto_name_at(epoch: i64) -> String {
        format!(
            "auto-{}",
            Local
                .timestamp_opt(epoch, 0)
                .earliest()
                .expect("valid epoch")
                .format("%Y%m%d-%H%M%S")
        )
    }

    fn snapshot_epoch(name: &str) -> i64 {
        parse_auto_snapshot_timestamp(name)
            .map(|dt| dt.timestamp())
            .unwrap_or(0)
    }

    /// Builds a shuffled mix of unique `auto-*` names (newest at `now_epoch` and older)
    /// and manual names, plus an occasional malformed `auto-*` name.
    fn snapshot_mix(
        rng: &mut PruneRng,
        now_epoch: i64,
        auto_count: usize,
        manual_count: usize,
    ) -> Vec<String> {
        let mut autos = Vec::with_capacity(auto_count + 1);
        let mut used = HashSet::new();
        let mut cursor = now_epoch;
        while autos.len() < auto_count {
            cursor -= 60 * (rng.below(24 * 60) as i64 + 1);
            let name = auto_name_at(cursor);
            if used.insert(name.clone()) {
                autos.push(name);
            }
        }
        if rng.below(4) == 0 {
            let broken = format!("auto-not-a-timestamp-{}", rng.below(1_000_000));
            if used.insert(broken.clone()) {
                autos.push(broken);
            }
        }

        let manuals: Vec<String> = (0..manual_count)
            .map(|i| format!("manual-{}-{i}", rng.below(10_000)))
            .collect();
        let mut all: Vec<String> = autos.into_iter().chain(manuals).collect();
        for i in (1..all.len()).rev() {
            let j = rng.below(i + 1);
            all.swap(i, j);
        }
        all
    }

    #[test]
    fn auto_snapshot_pruning_invariants_hold_for_generated_inputs() {
        const SEED: u64 = 0x5EED_0005_A1B0_0001;
        const CASES: usize = 200;
        let now_epoch = fixed_local_epoch("20261118-180000");
        let mut rng = PruneRng::new(SEED);

        for case in 0..CASES {
            let auto_count = rng.below(16);
            let manual_count = rng.below(5);
            let keep = rng.below(8) as i32;
            let snaps = snapshot_mix(&mut rng, now_epoch, auto_count, manual_count);
            let context = format!("seed={SEED:#x} case={case} keep={keep} snapshots={snaps:?}");

            let prune = auto_snapshots_to_prune(&snaps, keep);
            let autos: Vec<&String> = snaps
                .iter()
                .filter(|snapshot| is_auto_snapshot_name(snapshot))
                .collect();
            let expected_len = autos.len().saturating_sub(keep.max(0) as usize);
            assert_eq!(prune.len(), expected_len, "{context}: wrong prune count");

            for name in &prune {
                assert!(
                    is_auto_snapshot_name(name),
                    "{context}: manual snapshot {name:?} would be pruned"
                );
                assert!(
                    autos.contains(&name),
                    "{context}: pruned name {name:?} is not in the input"
                );
            }
            for name in &snaps {
                if !is_auto_snapshot_name(name) {
                    assert!(
                        !prune.contains(name),
                        "{context}: manual snapshot {name:?} was pruned"
                    );
                }
            }

            let epochs: Vec<i64> = prune.iter().map(|name| snapshot_epoch(name)).collect();
            assert!(
                epochs.windows(2).all(|pair| pair[0] <= pair[1]),
                "{context}: pruned names are not oldest-first"
            );

            let mut sorted: Vec<&String> = autos.clone();
            sorted.sort_by(|a, b| {
                snapshot_epoch(a)
                    .cmp(&snapshot_epoch(b))
                    .then_with(|| a.cmp(b))
            });
            let newest_kept: Vec<&String> = sorted
                .iter()
                .rev()
                .take(keep.max(0) as usize)
                .copied()
                .collect();
            for name in newest_kept {
                assert!(
                    !prune.contains(name),
                    "{context}: newest auto snapshot {name:?} was pruned"
                );
            }

            assert_eq!(
                auto_snapshots_to_prune(&snaps, keep),
                prune,
                "{context}: pruning is not deterministic"
            );
            let remaining: Vec<String> = snaps
                .iter()
                .filter(|snapshot| !prune.contains(snapshot))
                .cloned()
                .collect();
            assert!(
                auto_snapshots_to_prune(&remaining, keep).is_empty(),
                "{context}: pruning the survivors again would remove more snapshots"
            );
        }
    }

    #[test]
    fn tiered_pruning_invariants_hold_for_generated_inputs() {
        const SEED: u64 = 0x5EED_0005_A1B0_0002;
        const CASES: usize = 200;
        let now_epoch = fixed_local_epoch("20261118-180000");
        let mut rng = PruneRng::new(SEED);

        for case in 0..CASES {
            let auto_count = rng.below(24);
            let manual_count = rng.below(5);
            let snaps = snapshot_mix(&mut rng, now_epoch, auto_count, manual_count);
            let policy = RetentionPolicy {
                keep_recent: rng.below(6),
                keep_daily: rng.below(8),
                keep_weekly: rng.below(5),
            };
            let context =
                format!("seed={SEED:#x} case={case} policy={policy:?} snapshots={snaps:?}");

            let prune = auto_snapshots_to_prune_tiered(&snaps, policy, now_epoch);
            let autos: Vec<&String> = snaps
                .iter()
                .filter(|snapshot| is_auto_snapshot_name(snapshot))
                .collect();
            assert!(
                prune.len() <= autos.len(),
                "{context}: pruned more names than the input contains"
            );

            let unique: HashSet<&String> = prune.iter().collect();
            assert_eq!(
                unique.len(),
                prune.len(),
                "{context}: duplicate prune entries"
            );
            for name in &prune {
                assert!(
                    is_auto_snapshot_name(name),
                    "{context}: manual snapshot {name:?} would be pruned"
                );
                assert!(
                    autos.contains(&name),
                    "{context}: pruned name {name:?} is not in the input"
                );
            }
            for name in &snaps {
                if !is_auto_snapshot_name(name) {
                    assert!(
                        !prune.contains(name),
                        "{context}: manual snapshot {name:?} was pruned"
                    );
                }
            }

            let epochs: Vec<i64> = prune.iter().map(|name| snapshot_epoch(name)).collect();
            assert!(
                epochs.windows(2).all(|pair| pair[0] <= pair[1]),
                "{context}: pruned names are not oldest-first"
            );

            // `keep_recent` is counted on the newest-first ordering.
            let mut newest_first: Vec<&String> = autos.clone();
            newest_first.sort_by(|a, b| {
                snapshot_epoch(b)
                    .cmp(&snapshot_epoch(a))
                    .then_with(|| b.cmp(a))
            });
            let protected: Vec<&String> = newest_first
                .iter()
                .take(policy.keep_recent)
                .copied()
                .collect();
            for name in protected {
                assert!(
                    !prune.contains(name),
                    "{context}: keep_recent snapshot {name:?} was pruned"
                );
            }

            let remaining: Vec<String> = snaps
                .iter()
                .filter(|snapshot| !prune.contains(snapshot))
                .cloned()
                .collect();
            assert!(
                auto_snapshots_to_prune_tiered(&remaining, policy, now_epoch).is_empty(),
                "{context}: tiered pruning the survivors again would remove more snapshots"
            );
        }
    }

    #[test]
    fn should_create_auto_snapshot_interval_boundaries() {
        let base = fixed_local_epoch("20261118-180000");
        let interval = 300i64;

        assert!(should_create_auto_snapshot(&[], base, interval));

        let old_name = auto_name_at(base - interval);
        let old_epoch = snapshot_epoch(&old_name);
        assert!(should_create_auto_snapshot(
            std::slice::from_ref(&old_name),
            old_epoch + interval,
            interval
        ));
        assert!(!should_create_auto_snapshot(
            std::slice::from_ref(&old_name),
            old_epoch + interval - 1,
            interval
        ));

        // Manual and malformed names never count as the newest auto-snapshot.
        assert!(should_create_auto_snapshot(
            &["manual-20261118-175959".to_string()],
            base,
            interval
        ));
        assert!(should_create_auto_snapshot(
            &[
                "auto-not-a-timestamp".to_string(),
                "auto-20261340-999999".to_string(),
            ],
            base,
            interval
        ));

        // A negative interval is treated as zero, so any valid timestamp counts as elapsed.
        let newest = auto_name_at(base);
        let newest_epoch = snapshot_epoch(&newest);
        assert!(should_create_auto_snapshot(
            std::slice::from_ref(&newest),
            newest_epoch,
            -300
        ));
        assert!(should_create_auto_snapshot(
            std::slice::from_ref(&newest),
            newest_epoch,
            0
        ));
    }

    #[test]
    fn smart_auto_snapshot_skips_unchanged_workspace_and_triggers_on_change() {
        let tmp = std::env::temp_dir().join(format!(
            "aibox-smart-autosnap-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        let ws = tmp.join("dev-box");
        let snap_dir = tmp.join(".snapshots/dev-box");
        let old_snap = snap_dir.join("auto-20261113-100000");
        std::fs::create_dir_all(&ws).expect("ws");
        std::fs::write(ws.join("code.rs"), "fn main() {}\n").expect("write");
        // Ensure snapshot dir mtime is >= workspace mtime.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::create_dir_all(&old_snap).expect("snap");

        let snaps = vec!["auto-20261113-100000".to_string()];
        let old_epoch = parse_auto_snapshot_timestamp_epoch("auto-20261113-100000").expect("epoch");

        // Workspace is unchanged since old_snap -> skipped even after 600s.
        let ws_str = ws.to_string_lossy().to_string();
        assert!(decide_auto_snapshot(&AutoSnapshotRequest {
            environment_name: "dev-box",
            is_template: false,
            is_auto_snapshot_enabled: true,
            snapshots: &snaps,
            workspace_path: &ws_str,
            is_workspace_snapshot_enabled: true,
            keep_count: 5,
            last_attempt_epoch: None,
            now_epoch: old_epoch + 600,
            now_local_stamp: "20261113-101000",
        })
        .is_none());

        // Modify a file in workspace -> mtime advances -> auto-snapshot created.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(ws.join("code.rs"), "fn main() { println!(\"hi\"); }\n").expect("modify");
        assert!(decide_auto_snapshot(&AutoSnapshotRequest {
            environment_name: "dev-box",
            is_template: false,
            is_auto_snapshot_enabled: true,
            snapshots: &snaps,
            workspace_path: &ws_str,
            is_workspace_snapshot_enabled: true,
            keep_count: 5,
            last_attempt_epoch: None,
            now_epoch: old_epoch + 600,
            now_local_stamp: "20261113-101000",
        })
        .is_some());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
