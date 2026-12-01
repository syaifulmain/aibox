use std::path::Path;

use chrono::Local;

use serde_json::Value;

use crate::config::error::ConfigError;
use crate::config::model::{self, Config};
use crate::health::pool::{parse_incus_storage_info, sum_env_root_disk_quotas, StoragePoolInfo};
use crate::history::{
    acknowledge_operation_history, clear_operation_history, load_history_seen_marker,
    load_operation_history, recent_failed_history_count, record_operation_history,
    RecordOperationParams,
};
use crate::incus::catalog::{build_os_catalog, catalog_for_entries, OsCatalogEntry};
use crate::incus::list::{
    parse_checked as parse_incus_list_checked,
    parse_if_changed_checked as parse_incus_list_if_changed_checked,
    templates as extract_templates, CounterState, Environment, ParseDefaults,
};
use crate::process::CommandRunner;
use crate::secrets::error::SecretsError;
use crate::secrets::state::SecretsState;
use crate::task::lock::{acquire_cli_task_lock, is_task_lock_active, release_cli_task_lock};
use crate::util::error::IoError;
use crate::util::paths::{
    clean_path, configured_system_path, default_os_storage_path, default_workspace_path,
    resolve_project_aibox_dir,
};
use crate::workspace::file_access::{
    apply_file_access_state, ApplyFileAccessResult, FileAccessEnvInput,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPaths {
    pub project_dir: String,
    pub system_path: String,
    pub workspace_base: String,
    pub state_dir: String,
    pub config_file_path: String,
    pub os_storage_path: String,
}

impl ResolvedPaths {
    pub fn resolve(path_override: Option<&str>, project_mode: bool, cwd: &str) -> Self {
        let system_path = match path_override {
            Some(p) if !p.is_empty() && project_mode => {
                let aibox_dir = resolve_project_aibox_dir(p, cwd);
                clean_path(&aibox_dir)
            }
            Some(p) if !p.is_empty() => clean_path(p),
            _ if project_mode => clean_path(&resolve_project_aibox_dir("", cwd)),
            _ => configured_system_path(),
        };

        let project_dir = if project_mode {
            match path_override {
                Some(p) if !p.is_empty() => clean_path(p),
                _ => clean_path(cwd),
            }
        } else {
            String::new()
        };

        let default_ws = if project_mode {
            clean_path(&format!("{system_path}/workspaces"))
        } else {
            default_workspace_path()
        };
        let default_os = default_os_storage_path();
        let config_file_path = clean_path(&format!("{system_path}/config.json"));
        let state_dir = if project_mode {
            clean_path(&format!("{system_path}/state"))
        } else {
            clean_path(&format!("{system_path}/.state"))
        };

        Self {
            project_dir,
            system_path,
            workspace_base: default_ws,
            state_dir,
            config_file_path,
            os_storage_path: default_os,
        }
    }
}

/// Typed error for `Engine` operations.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("Incus daemon is not reachable: {0}")]
    IncusDaemonUnreachable(String),
    #[error("invalid JSON from {context}: {source}")]
    InvalidJson {
        context: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Secrets(#[from] SecretsError),
    #[error(transparent)]
    Io(#[from] IoError),
}

/// Raw Incus CLI outputs captured during `Engine::fetch_snapshot` on a worker thread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawSnapshot {
    pub list_json: Vec<u8>,
    pub images_json: Vec<u8>,
    pub storage_info_text: String,
    pub pool_size_text: String,
    pub include_catalog: bool,
    pub include_pool: bool,
}

/// Pure parameters controlling how `Engine::apply_snapshot` parses and evaluates a snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefreshContext {
    pub elapsed_wall_ns: i64,
    pub track_cpu_and_net: bool,
    pub force_reparse: bool,
    pub disk_warn_percent: i32,
    pub disk_critical_percent: i32,
    pub downloading_os_id: String,
    pub compute_pool_quotas: bool,
}

/// Change flags and derived pool quota totals returned by `Engine::apply_snapshot`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefreshDelta {
    pub environments_changed: bool,
    pub catalog_changed: bool,
    pub pool_changed: bool,
    pub list_parsed: bool,
    pub allocated_bytes: i64,
    pub unbounded_count: i32,
}

/// In-memory cache of operation history entries and the seen marker.
#[derive(Debug, Clone, Default)]
pub struct HistoryCache {
    pub entries: Vec<Value>,
    pub seen_id: String,
    pub loaded: bool,
}

pub struct Engine {
    pub paths: ResolvedPaths,
    pub config: Config,
    pub environments: Vec<Environment>,
    pub templates: Vec<Environment>,
    pub os_catalog: Vec<OsCatalogEntry>,
    pub pool_info: StoragePoolInfo,
    pub counter_state: CounterState,
    pub secrets: SecretsState,
    pub file_access: ApplyFileAccessResult,
    pub history_cache: HistoryCache,
}

impl Engine {
    pub fn new(path_override: Option<&str>, project_mode: bool, cwd: &str) -> Self {
        let mut paths = ResolvedPaths::resolve(path_override, project_mode, cwd);
        let config = if Path::new(&paths.config_file_path).exists() {
            match model::load_checked(
                &paths.config_file_path,
                &paths.workspace_base,
                &paths.os_storage_path,
            ) {
                Ok(cfg) => cfg,
                Err(err) => {
                    eprintln!("warning: {err}; using default configuration");
                    Config::new_defaults(&paths.workspace_base, &paths.os_storage_path)
                }
            }
        } else {
            Config::new_defaults(&paths.workspace_base, &paths.os_storage_path)
        };
        paths.workspace_base = config.workspace_base.clone();
        paths.os_storage_path = config.os_storage_path.clone();

        let mut secrets = SecretsState::new(String::new());
        secrets.set_secrets_store_path("", false);

        Self {
            paths,
            config,
            environments: Vec::new(),
            templates: Vec::new(),
            os_catalog: Vec::new(),
            pool_info: StoragePoolInfo::default(),
            counter_state: CounterState::new(),
            secrets,
            file_access: ApplyFileAccessResult::default(),
            history_cache: HistoryCache::default(),
        }
    }

    pub fn from_parts(paths: ResolvedPaths, config: Config, secrets: SecretsState) -> Self {
        Self {
            paths,
            config,
            environments: Vec::new(),
            templates: Vec::new(),
            os_catalog: Vec::new(),
            pool_info: StoragePoolInfo::default(),
            counter_state: CounterState::new(),
            secrets,
            file_access: ApplyFileAccessResult::default(),
            history_cache: HistoryCache::default(),
        }
    }

    fn parse_defaults(&self) -> ParseDefaults {
        ParseDefaults {
            auto_snapshot: self.config.auto_snapshot_enabled,
            auto_stop: self.config.watchdog_auto_stop,
            record_sessions: self.config.record_sessions,
        }
    }

    fn refresh_file_access(&mut self) {
        let inputs: Vec<FileAccessEnvInput> = self
            .environments
            .iter()
            .map(|e| FileAccessEnvInput {
                name: e.name.clone(),
                running: e.running,
            })
            .collect();
        self.file_access = apply_file_access_state(&self.paths.state_dir, &inputs);
    }

    /// Fetches raw Incus CLI outputs without mutating `Engine` (safe to run on a worker thread).
    pub fn fetch_snapshot(runner: &dyn CommandRunner) -> Result<RawSnapshot, EngineError> {
        Self::fetch_snapshot_with_options(runner, true, true)
    }

    /// Fetches raw Incus CLI outputs with optional catalog and storage pool queries,
    /// running independent `incus` queries concurrently when `runner` is `Sync`.
    pub fn fetch_snapshot_parallel(
        runner: &(impl CommandRunner + Sync),
        include_catalog: bool,
        include_pool: bool,
    ) -> Result<RawSnapshot, EngineError> {
        if !include_catalog && !include_pool {
            return Self::fetch_snapshot_with_options(runner, false, false);
        }

        let (list_res, images_json, pool_pair) = std::thread::scope(|scope| {
            let list_handle = scope.spawn(|| runner.run("incus", &["list", "--format=json"]));
            let images_handle = include_catalog.then(|| {
                scope.spawn(|| {
                    let img_out = runner.run("incus", &["image", "list", "--format=json"]);
                    if img_out.exit_code == 0 {
                        img_out.std_out.into_bytes()
                    } else {
                        Vec::new()
                    }
                })
            });
            let pool_handle = include_pool.then(|| {
                scope.spawn(|| {
                    let mut storage_info_text = String::new();
                    let mut pool_size_text = String::new();
                    let mut pool_out =
                        runner.run("incus", &["storage", "info", "default", "--bytes"]);
                    if pool_out.exit_code != 0 {
                        pool_out = runner.run("incus", &["storage", "info", "default"]);
                    }
                    if pool_out.exit_code == 0 {
                        storage_info_text = pool_out.std_out;
                    }
                    let size_out = runner.run("incus", &["storage", "get", "default", "size"]);
                    if size_out.exit_code == 0 {
                        pool_size_text = size_out.std_out.trim().to_string();
                    }
                    (storage_info_text, pool_size_text)
                })
            });

            let out = list_handle.join().unwrap_or_default();
            let images = images_handle
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            let pool = pool_handle.and_then(|h| h.join().ok()).unwrap_or_default();
            (out, images, pool)
        });

        if list_res.exit_code != 0 {
            let err = list_res.std_err.trim();
            return Err(EngineError::IncusDaemonUnreachable(if err.is_empty() {
                "Incus daemon is not reachable.".to_string()
            } else {
                err.to_string()
            }));
        }

        Ok(RawSnapshot {
            list_json: list_res.std_out.into_bytes(),
            images_json,
            storage_info_text: pool_pair.0,
            pool_size_text: pool_pair.1,
            include_catalog,
            include_pool,
        })
    }

    /// Fetches raw Incus CLI outputs with optional catalog and storage pool queries.
    pub fn fetch_snapshot_with_options(
        runner: &dyn CommandRunner,
        include_catalog: bool,
        include_pool: bool,
    ) -> Result<RawSnapshot, EngineError> {
        let out = runner.run("incus", &["list", "--format=json"]);
        if out.exit_code != 0 {
            let err = out.std_err.trim();
            return Err(EngineError::IncusDaemonUnreachable(if err.is_empty() {
                "Incus daemon is not reachable.".to_string()
            } else {
                err.to_string()
            }));
        }

        let mut images_json = Vec::new();
        if include_catalog {
            let img_out = runner.run("incus", &["image", "list", "--format=json"]);
            if img_out.exit_code == 0 {
                images_json = img_out.std_out.into_bytes();
            }
        }

        let mut storage_info_text = String::new();
        let mut pool_size_text = String::new();
        if include_pool {
            let mut pool_out = runner.run("incus", &["storage", "info", "default", "--bytes"]);
            if pool_out.exit_code != 0 {
                pool_out = runner.run("incus", &["storage", "info", "default"]);
            }
            if pool_out.exit_code == 0 {
                storage_info_text = pool_out.std_out;
            }

            let size_out = runner.run("incus", &["storage", "get", "default", "size"]);
            if size_out.exit_code == 0 {
                pool_size_text = size_out.std_out.trim().to_string();
            }
        }

        Ok(RawSnapshot {
            list_json: out.std_out.into_bytes(),
            images_json,
            storage_info_text,
            pool_size_text,
            include_catalog,
            include_pool,
        })
    }

    /// Applies a previously fetched `RawSnapshot` to `Engine` state and returns what changed.
    pub fn apply_snapshot(
        &mut self,
        raw: &RawSnapshot,
        ctx: &RefreshContext,
    ) -> Result<RefreshDelta, EngineError> {
        let defaults = self.parse_defaults();
        let parsed_envs = if ctx.force_reparse || !ctx.track_cpu_and_net {
            let envs = parse_incus_list_checked(
                &raw.list_json,
                &self.paths.workspace_base,
                &mut self.counter_state,
                ctx.elapsed_wall_ns,
                defaults,
                ctx.track_cpu_and_net,
            )
            .map_err(|source| EngineError::InvalidJson {
                context: "incus list",
                source,
            })?;
            if ctx.track_cpu_and_net {
                self.counter_state.last_list_hash = Some(crate::incus::list::hash_list_inputs(
                    &raw.list_json,
                    &self.paths.workspace_base,
                    defaults,
                ));
                self.counter_state.last_parse_had_active_rates = envs.iter().any(|e| {
                    e.running && (e.cpu_percent > 0 || e.net_rx_rate > 0 || e.net_tx_rate > 0)
                });
            }
            Some(envs)
        } else {
            parse_incus_list_if_changed_checked(
                &raw.list_json,
                &self.paths.workspace_base,
                &mut self.counter_state,
                ctx.elapsed_wall_ns,
                defaults,
                ctx.track_cpu_and_net,
            )
            .map_err(|source| EngineError::InvalidJson {
                context: "incus list",
                source,
            })?
        };

        let mut delta = RefreshDelta::default();
        if let Some(mut envs) = parsed_envs {
            delta.list_parsed = true;
            if ctx.disk_warn_percent > 0 || ctx.disk_critical_percent > 0 {
                for env in &mut envs {
                    env.disk_alert_level = if ctx.disk_critical_percent > 0
                        && env.disk_percent >= ctx.disk_critical_percent
                    {
                        2
                    } else if ctx.disk_warn_percent > 0 && env.disk_percent >= ctx.disk_warn_percent
                    {
                        1
                    } else {
                        0
                    };
                }
            }
            delta.environments_changed = envs != self.environments;
            self.templates = extract_templates(&envs).into_iter().cloned().collect();
            self.environments = envs;
        }

        // Root file access lives outside `incus list`, so its state must be
        // re-evaluated on every refresh, not only when the list JSON changes.
        if delta.list_parsed || !self.environments.is_empty() || !self.file_access.envs.is_empty() {
            self.refresh_file_access();
        }

        if raw.include_catalog {
            let next_catalog = if !self.config.os_catalog.is_empty() {
                catalog_for_entries(
                    &self.config.os_catalog,
                    &raw.images_json,
                    &ctx.downloading_os_id,
                    &self.config.os_storage_path,
                )
            } else {
                build_os_catalog(&raw.images_json, &ctx.downloading_os_id)
            };
            delta.catalog_changed = next_catalog != self.os_catalog;
            self.os_catalog = next_catalog;
        }

        if raw.include_pool {
            let mut next_pool = parse_incus_storage_info(&raw.storage_info_text);
            if next_pool.valid && !raw.pool_size_text.is_empty() {
                next_pool.size_text = raw.pool_size_text.clone();
                next_pool.resizable = true;
            }
            if ctx.compute_pool_quotas {
                let (allocated, unbounded) =
                    sum_env_root_disk_quotas(&self.environments, "", &next_pool.name);
                delta.allocated_bytes = allocated;
                delta.unbounded_count = unbounded;
            }
            delta.pool_changed = next_pool != self.pool_info;
            self.pool_info = next_pool;
        }

        Ok(delta)
    }

    /// Synchronous refresh of `incus list --format=json` (used by CLI).
    pub fn refresh_sync(
        &mut self,
        runner: &dyn CommandRunner,
    ) -> Result<RefreshDelta, EngineError> {
        let raw = Self::fetch_snapshot_with_options(runner, false, false)?;
        self.apply_snapshot(&raw, &RefreshContext::default())
    }

    /// Full synchronous refresh: `incus list`, `incus image list`, and `incus storage info`.
    pub fn refresh(&mut self, runner: &dyn CommandRunner) -> Result<RefreshDelta, EngineError> {
        let raw = Self::fetch_snapshot(runner)?;
        self.apply_snapshot(&raw, &RefreshContext::default())
    }

    pub fn is_task_lock_active(&self) -> (bool, i64) {
        is_task_lock_active(Path::new(&self.paths.state_dir), false)
    }

    pub fn acquire_cli_task_lock(&self, description: &str, env_name: &str) -> bool {
        acquire_cli_task_lock(
            Path::new(&self.paths.state_dir),
            false,
            description,
            env_name,
        )
    }

    pub fn release_cli_task_lock(&self) {
        release_cli_task_lock(Path::new(&self.paths.state_dir));
    }

    /// Runs a shell script synchronously under `/bin/bash -c` and records operation history.
    pub fn run_script_blocking(
        &mut self,
        runner: &dyn CommandRunner,
        description: &str,
        env_name: &str,
        script: &str,
    ) -> i32 {
        let started_at = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let out = runner.run_with_timeout("/bin/bash", &["-c", script], None);
        let mut combined = Vec::new();
        combined.extend_from_slice(out.std_out.as_bytes());
        if !out.std_err.is_empty() {
            if !combined.is_empty() && !combined.ends_with(b"\n") {
                combined.push(b'\n');
            }
            combined.extend_from_slice(out.std_err.as_bytes());
        }

        let status = if out.exit_code == 0 {
            "success"
        } else {
            "failed"
        };
        let secret_vals = self.secrets.all_secret_values();
        if let Some(entries) = record_operation_history(&RecordOperationParams {
            state_dir: &self.paths.state_dir,
            description,
            env_name,
            status,
            exit_code: out.exit_code,
            started_at_iso: &started_at,
            log_bytes: &combined,
            secret_values: &secret_vals,
            reason: "",
            max_entries: 50,
        }) {
            self.set_history_cache(entries);
        }

        out.exit_code
    }

    /// Reloads operation history and the seen marker from disk into the in-memory cache.
    pub fn reload_history(&mut self) {
        self.history_cache.entries = load_operation_history(&self.paths.state_dir);
        self.history_cache.seen_id = load_history_seen_marker(&self.paths.state_dir);
        self.history_cache.loaded = true;
    }

    /// Returns cached history entries, loading from disk only if not yet loaded.
    pub fn operation_history(&mut self) -> &[Value] {
        if !self.history_cache.loaded {
            self.reload_history();
        }
        &self.history_cache.entries
    }

    /// Returns cached history entries without touching disk.
    pub fn cached_operation_history(&self) -> &[Value] {
        &self.history_cache.entries
    }

    /// Returns the cached seen marker ID without touching disk.
    pub fn history_seen_id(&self) -> &str {
        &self.history_cache.seen_id
    }

    /// Counts unread failed history entries from the in-memory cache without touching disk.
    pub fn recent_failed_history_count(&self) -> i32 {
        recent_failed_history_count(&self.history_cache.entries, &self.history_cache.seen_id)
    }

    /// Updates the in-memory history cache after a new entry is recorded.
    pub fn set_history_cache(&mut self, entries: Vec<Value>) {
        self.history_cache.entries = entries;
        self.history_cache.loaded = true;
    }

    /// Marks the in-memory history cache as stale so the next access reloads from disk.
    pub fn invalidate_history(&mut self) {
        self.history_cache.loaded = false;
    }

    /// Acknowledges the newest cached history entry and updates the in-memory seen marker.
    pub fn acknowledge_history(&mut self) -> Option<String> {
        if !self.history_cache.loaded {
            self.reload_history();
        }
        let newest_id = self
            .history_cache
            .entries
            .first()
            .and_then(|v| v.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let next_seen = acknowledge_operation_history(
            &self.paths.state_dir,
            newest_id,
            &self.history_cache.seen_id,
        )?;
        self.history_cache.seen_id = next_seen.clone();
        Some(next_seen)
    }

    /// Clears all persisted history and resets the in-memory cache.
    pub fn clear_history(&mut self) {
        clear_operation_history(&self.paths.state_dir);
        self.history_cache.entries.clear();
        self.history_cache.seen_id.clear();
        self.history_cache.loaded = true;
    }

    pub fn selected_environment(&self, selected_index: i32) -> Option<&Environment> {
        if selected_index < 0 {
            return None;
        }
        self.environments.get(selected_index as usize)
    }

    pub fn environments_json(&self) -> String {
        serde_json::to_string(&self.environments).unwrap_or_else(|_| "[]".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::CommandOutput;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct MockRunner {
        calls: RefCell<Vec<(String, Vec<String>)>>,
        list_exit_code: i32,
        list_json: String,
        list_stderr: String,
        image_exit_code: i32,
        image_json: String,
        pool_exit_code: i32,
        pool_info_out: String,
        pool_size_out: String,
    }

    impl MockRunner {
        fn new(list_json: &str) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                list_exit_code: 0,
                list_json: list_json.to_string(),
                list_stderr: String::new(),
                image_exit_code: 0,
                image_json: "[]".to_string(),
                pool_exit_code: 0,
                pool_info_out: "info:\n  description: \"\"\n  driver: btrfs\n  name: default\n  space used: 1000\n  total space: 10000\n".to_string(),
                pool_size_out: "20GiB\n".to_string(),
            }
        }
    }

    impl CommandRunner for MockRunner {
        fn run(&self, program: &str, args: &[&str]) -> CommandOutput {
            self.calls.borrow_mut().push((
                program.to_string(),
                args.iter().map(|s| s.to_string()).collect(),
            ));
            if program == "incus" && args.first() == Some(&"list") {
                CommandOutput {
                    exit_code: self.list_exit_code,
                    std_out: self.list_json.clone(),
                    std_err: self.list_stderr.clone(),
                }
            } else if program == "incus" && args.first() == Some(&"image") {
                CommandOutput {
                    exit_code: self.image_exit_code,
                    std_out: self.image_json.clone(),
                    std_err: String::new(),
                }
            } else if program == "incus" && args.first() == Some(&"storage") {
                if args.get(1) == Some(&"get") {
                    CommandOutput {
                        exit_code: self.pool_exit_code,
                        std_out: self.pool_size_out.clone(),
                        std_err: String::new(),
                    }
                } else {
                    CommandOutput {
                        exit_code: self.pool_exit_code,
                        std_out: self.pool_info_out.clone(),
                        std_err: String::new(),
                    }
                }
            } else {
                CommandOutput {
                    exit_code: 0,
                    std_out: "ok\n".to_string(),
                    std_err: String::new(),
                }
            }
        }

        fn socket_writable(&self, _path: &str) -> bool {
            true
        }
    }

    /// Runner whose `incus list` output advances on each call while images and
    /// storage queries stay fixed, so refresh failures can be replayed in order.
    struct SequenceRunner {
        list_outputs: RefCell<VecDeque<CommandOutput>>,
    }

    impl SequenceRunner {
        fn new(list_outputs: Vec<CommandOutput>) -> Self {
            Self {
                list_outputs: RefCell::new(list_outputs.into()),
            }
        }

        fn list_ok(json: &str) -> CommandOutput {
            CommandOutput {
                exit_code: 0,
                std_out: json.to_string(),
                std_err: String::new(),
            }
        }

        fn list_failure(stderr: &str) -> CommandOutput {
            CommandOutput {
                exit_code: 1,
                std_out: String::new(),
                std_err: stderr.to_string(),
            }
        }
    }

    impl CommandRunner for SequenceRunner {
        fn run(&self, program: &str, args: &[&str]) -> CommandOutput {
            if program == "incus" && args.first() == Some(&"list") {
                return self
                    .list_outputs
                    .borrow_mut()
                    .pop_front()
                    .unwrap_or_else(|| Self::list_ok("[]"));
            }
            if program == "incus" && args.first() == Some(&"image") {
                return CommandOutput {
                    exit_code: 0,
                    std_out: "[]".to_string(),
                    std_err: String::new(),
                };
            }
            if program == "incus" && args.first() == Some(&"storage") {
                let std_out = if args.get(1) == Some(&"get") {
                    "20GiB\n".to_string()
                } else {
                    "info:\n  description: \"\"\n  driver: btrfs\n  name: default\n  space used: 1000\n  total space: 10000\n".to_string()
                };
                return CommandOutput {
                    exit_code: 0,
                    std_out,
                    std_err: String::new(),
                };
            }
            CommandOutput {
                exit_code: 0,
                std_out: String::new(),
                std_err: String::new(),
            }
        }

        fn socket_writable(&self, _path: &str) -> bool {
            true
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aibox_engine_{name}_{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn engine_refresh_and_run_script_blocking() {
        let dir = temp_dir("refresh");
        let sys_dir = dir.join("sys");
        fs::create_dir_all(sys_dir.join(".state")).expect("mkdir");
        let paths = ResolvedPaths::resolve(Some(&sys_dir.to_string_lossy()), false, "/tmp");
        let cfg = Config::new_defaults(&paths.workspace_base, &paths.os_storage_path);
        let secrets = SecretsState::new(dir.join("secrets.json").to_string_lossy().to_string());
        let mut engine = Engine::from_parts(paths, cfg, secrets);

        let runner = MockRunner::new(
            r#"[{"name":"dev","type":"container","status":"Running","config":{},"expanded_devices":{},"snapshots":[]}]"#,
        );

        engine.refresh(&runner).expect("refresh");
        assert_eq!(engine.environments.len(), 1);
        assert_eq!(engine.environments[0].name, "dev");
        assert!(engine.selected_environment(0).is_some());
        assert!(engine.selected_environment(1).is_none());

        let code = engine.run_script_blocking(&runner, "Test op", "dev", "echo hi");
        assert_eq!(code, 0);
        assert_eq!(engine.cached_operation_history().len(), 1);
        assert_eq!(
            engine.cached_operation_history()[0]["description"],
            "Test op"
        );
        assert_eq!(engine.recent_failed_history_count(), 0);

        let history = crate::history::load_operation_history(&engine.paths.state_dir);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0]["description"], "Test op");

        // Deleting files on disk does not affect cached count until invalidated/reloaded.
        let _ = fs::remove_dir_all(crate::history::history_dir_path(&engine.paths.state_dir));
        assert_eq!(engine.cached_operation_history().len(), 1);

        engine.clear_history();
        assert!(engine.cached_operation_history().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn engine_history_cache_tracks_unread_failures_and_acknowledges() {
        let dir = temp_dir("hist-cache");
        let sys_dir = dir.join("sys");
        fs::create_dir_all(sys_dir.join(".state")).expect("mkdir");
        let paths = ResolvedPaths::resolve(Some(&sys_dir.to_string_lossy()), false, "/tmp");
        let cfg = Config::new_defaults(&paths.workspace_base, &paths.os_storage_path);
        let secrets = SecretsState::new(dir.join("secrets.json").to_string_lossy().to_string());
        let mut engine = Engine::from_parts(paths, cfg, secrets);

        let entries = record_operation_history(&RecordOperationParams {
            state_dir: &engine.paths.state_dir,
            max_entries: 50,
            description: "Failing op",
            env_name: "dev",
            status: "failed",
            exit_code: 1,
            started_at_iso: "",
            log_bytes: b"boom\n",
            reason: "",
            secret_values: &[],
        })
        .unwrap();
        engine.set_history_cache(entries);
        assert_eq!(engine.recent_failed_history_count(), 1);

        let seen = engine.acknowledge_history().unwrap();
        assert!(!seen.is_empty());
        assert_eq!(engine.recent_failed_history_count(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    fn make_test_engine(name: &str) -> (PathBuf, Engine) {
        let dir = temp_dir(name);
        let sys_dir = dir.join("sys");
        fs::create_dir_all(sys_dir.join(".state")).expect("mkdir");
        let paths = ResolvedPaths::resolve(Some(&sys_dir.to_string_lossy()), false, "/tmp");
        let cfg = Config::new_defaults(&paths.workspace_base, &paths.os_storage_path);
        let secrets = SecretsState::new(dir.join("secrets.json").to_string_lossy().to_string());
        (dir, Engine::from_parts(paths, cfg, secrets))
    }

    #[test]
    fn refresh_fails_when_incus_daemon_is_unreachable() {
        let (dir, mut engine) = make_test_engine("daemon-down");
        let mut runner = MockRunner::new("[]");
        runner.list_exit_code = 1;
        runner.list_stderr = "Error: Get \"http://unix.socket/1.0\": dial unix".to_string();

        let err = engine.refresh(&runner).expect_err("expected daemon error");
        assert!(matches!(err, EngineError::IncusDaemonUnreachable(_)));
        assert!(err.to_string().contains("dial unix"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_fails_on_corrupted_list_json() {
        let (dir, mut engine) = make_test_engine("bad-json");
        let runner = MockRunner::new("{not valid json");

        let err = engine.refresh(&runner).expect_err("expected JSON error");
        assert!(matches!(
            err,
            EngineError::InvalidJson {
                context: "incus list",
                ..
            }
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_succeeds_when_pool_is_missing() {
        let (dir, mut engine) = make_test_engine("no-pool");
        let mut runner = MockRunner::new(
            r#"[{"name":"box1","type":"container","status":"Stopped","config":{},"expanded_devices":{},"snapshots":[]}]"#,
        );
        runner.pool_exit_code = 1;
        runner.pool_info_out.clear();
        runner.pool_size_out.clear();

        let delta = engine.refresh(&runner).expect("refresh without pool");
        assert!(delta.environments_changed);
        assert_eq!(engine.environments.len(), 1);
        assert_eq!(engine.environments[0].name, "box1");
        assert!(!engine.pool_info.valid);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_snapshot_reports_refresh_delta_flags() {
        let (dir, mut engine) = make_test_engine("delta-flags");
        let mut runner = MockRunner::new(
            r#"[{"name":"box1","type":"container","status":"Running","config":{},"expanded_devices":{},"snapshots":[]}]"#,
        );
        let raw1 = Engine::fetch_snapshot(&runner).expect("fetch 1");
        let ctx = RefreshContext {
            track_cpu_and_net: true,
            compute_pool_quotas: true,
            ..RefreshContext::default()
        };
        let d1 = engine.apply_snapshot(&raw1, &ctx).expect("apply 1");
        assert!(d1.environments_changed);
        assert!(d1.catalog_changed);
        assert!(d1.pool_changed);
        assert!(d1.list_parsed);
        assert_eq!(d1.unbounded_count, 1);

        // Identical snapshot on next tick should report no changes.
        let d2 = engine.apply_snapshot(&raw1, &ctx).expect("apply 2");
        assert!(!d2.environments_changed);
        assert!(!d2.catalog_changed);
        assert!(!d2.pool_changed);

        // Changing pool size triggers pool_changed only.
        runner.pool_size_out = "50GiB\n".to_string();
        let raw2 = Engine::fetch_snapshot(&runner).expect("fetch 2");
        let d3 = engine.apply_snapshot(&raw2, &ctx).expect("apply 3");
        assert!(!d3.environments_changed);
        assert!(!d3.catalog_changed);
        assert!(d3.pool_changed);
        assert_eq!(engine.pool_info.size_text, "50GiB");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_refresh_failures_never_record_or_duplicate_history() {
        let (dir, mut engine) = make_test_engine("refresh-failure-flood");

        // Seed three entries (two failed, one success) through the public API.
        for (description, status) in [
            ("Failing op", "failed"),
            ("Successful op", "success"),
            ("Another failure", "failed"),
        ] {
            record_operation_history(&RecordOperationParams {
                state_dir: &engine.paths.state_dir,
                max_entries: 50,
                description,
                env_name: "dev",
                status,
                exit_code: if status == "failed" { 1 } else { 0 },
                started_at_iso: "",
                log_bytes: b"entry\n",
                reason: "",
                secret_values: &[],
            })
            .expect("seed history");
        }
        engine.reload_history();
        assert_eq!(engine.cached_operation_history().len(), 3);
        assert_eq!(engine.recent_failed_history_count(), 2);

        // Product policy: refresh errors go back to the caller and are never
        // written to operation history, so a dead daemon cannot flood 50 slots.
        let outputs = (0..60)
            .map(|_| SequenceRunner::list_ok("{not valid json"))
            .collect::<Vec<_>>();
        let runner = SequenceRunner::new(outputs);
        for _ in 0..60 {
            assert!(engine.refresh(&runner).is_err());
        }
        engine.reload_history();
        assert_eq!(
            engine.cached_operation_history().len(),
            3,
            "refresh failures must not append history"
        );
        assert_eq!(
            load_operation_history(&engine.paths.state_dir).len(),
            3,
            "refresh failures must not touch the on-disk history file"
        );
        assert_eq!(engine.recent_failed_history_count(), 2);

        // A real operation still records exactly one new entry.
        let code = engine.run_script_blocking(&MockRunner::new("[]"), "Real op", "dev", "true");
        assert_eq!(code, 0);
        engine.reload_history();
        assert_eq!(engine.cached_operation_history().len(), 4);
        assert_eq!(engine.recent_failed_history_count(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_failure_preserves_environments_and_history_cache() {
        let (dir, mut engine) = make_test_engine("refresh-failure-invariants");
        let runner = SequenceRunner::new(vec![
            SequenceRunner::list_ok(
                r#"[{"name":"dev","type":"container","status":"Running","config":{},"expanded_devices":{},"snapshots":[]}]"#,
            ),
            SequenceRunner::list_ok("{not valid json"),
            SequenceRunner::list_ok("{not valid json"),
            SequenceRunner::list_failure(
                "Error: Get \"http://unix.socket/1.0\": dial unix /var/lib/incus/unix.socket: connect: no such file or directory",
            ),
        ]);

        // 1. A successful refresh loads the environment.
        let delta = engine.refresh(&runner).expect("first refresh");
        assert!(delta.environments_changed);
        assert_eq!(engine.environments.len(), 1);
        assert_eq!(engine.environments[0].name, "dev");

        // Seed one failed history entry through the public API. Refresh errors
        // must neither lose it nor append duplicates.
        let seeded = record_operation_history(&RecordOperationParams {
            state_dir: &engine.paths.state_dir,
            max_entries: 50,
            description: "Refresh failed",
            env_name: "dev",
            status: "failed",
            exit_code: 1,
            started_at_iso: "",
            log_bytes: b"refresh failure\n",
            reason: "incus list returned invalid JSON",
            secret_values: &[],
        })
        .expect("seed history");
        engine.set_history_cache(seeded);
        assert_eq!(engine.recent_failed_history_count(), 1);

        // 2. Corrupt JSON must keep the previously loaded environment and history.
        let err = engine.refresh(&runner).expect_err("corrupt json");
        assert!(matches!(
            err,
            EngineError::InvalidJson {
                context: "incus list",
                ..
            }
        ));
        assert_eq!(engine.environments.len(), 1);
        assert_eq!(engine.environments[0].name, "dev");
        assert_eq!(engine.recent_failed_history_count(), 1);

        // 3. Repeating the identical failure and reloading twice must not duplicate.
        let err = engine.refresh(&runner).expect_err("corrupt json again");
        assert!(matches!(err, EngineError::InvalidJson { .. }));
        engine.reload_history();
        engine.reload_history();
        assert_eq!(engine.cached_operation_history().len(), 1);
        assert_eq!(engine.recent_failed_history_count(), 1);
        assert_eq!(
            load_operation_history(&engine.paths.state_dir).len(),
            1,
            "repeated refresh failures duplicated history entries"
        );

        // 4. A daemon outage is a structured error and leaves state intact.
        let err = engine.refresh(&runner).expect_err("daemon down");
        assert!(matches!(err, EngineError::IncusDaemonUnreachable(_)));
        assert_eq!(engine.environments.len(), 1);
        assert_eq!(engine.environments[0].name, "dev");
        assert_eq!(engine.cached_operation_history().len(), 1);
        assert_eq!(engine.recent_failed_history_count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolved_paths_and_history_cache_are_consistent() {
        let dir = temp_dir("resolved-paths");
        let dir_text = dir.to_string_lossy();
        let project = ResolvedPaths::resolve(Some(&dir_text), true, "/base");
        let expected_system = crate::util::paths::clean_path(&format!("{dir_text}/aibox"));
        assert_eq!(project.system_path, expected_system);
        assert_eq!(
            project.project_dir,
            crate::util::paths::clean_path(&dir_text)
        );
        assert_eq!(project.state_dir, format!("{}/state", project.system_path));
        assert_eq!(
            project.config_file_path,
            format!("{}/config.json", project.system_path)
        );
        assert_eq!(
            project.workspace_base,
            format!("{}/workspaces", project.system_path)
        );

        let global = ResolvedPaths::resolve(None, false, "/base");
        assert_eq!(global.project_dir, "");
        assert!(global.state_dir.ends_with("/.state"));

        let mut engine = Engine::new(Some(&dir_text), true, "/base");
        assert!(engine.selected_environment(-1).is_none());
        assert!(engine.selected_environment(0).is_none());
        assert_eq!(engine.environments_json(), "[]");

        engine.set_history_cache(vec![
            serde_json::json!({"id":"newest","status":"failed"}),
            serde_json::json!({"id":"older","status":"success"}),
        ]);
        assert_eq!(engine.operation_history().len(), 2);
        assert_eq!(engine.recent_failed_history_count(), 1);
        assert_eq!(engine.acknowledge_history().as_deref(), Some("newest"));
        assert_eq!(engine.history_seen_id(), "newest");
        assert_eq!(engine.recent_failed_history_count(), 0);

        engine.invalidate_history();
        assert!(!engine.history_cache.loaded);
        engine.clear_history();
        assert!(engine.cached_operation_history().is_empty());
        assert!(engine.history_seen_id().is_empty());
        assert!(engine.operation_history().is_empty());

        let from_parts = Engine::from_parts(project, engine.config.clone(), engine.secrets.clone());
        assert_eq!(
            from_parts.paths.state_dir,
            format!("{expected_system}/state")
        );
        assert!(from_parts.os_catalog.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    /// Immutable runner so it satisfies the `Sync` bound of the parallel fetch path.
    struct ParallelRunner {
        list_code: i32,
        list_json: String,
        list_stderr: String,
        image_code: i32,
        image_json: String,
        pool_bytes_code: i32,
        pool_plain_code: i32,
        pool_info_out: String,
        pool_size_code: i32,
        pool_size_out: String,
        bash_code: i32,
        bash_stdout: String,
        bash_stderr: String,
    }

    impl ParallelRunner {
        fn new(list_json: &str) -> Self {
            Self {
                list_code: 0,
                list_json: list_json.to_string(),
                list_stderr: String::new(),
                image_code: 0,
                image_json: r#"[{"name":"alpine","type":"container"}]"#.to_string(),
                pool_bytes_code: 0,
                pool_plain_code: 0,
                pool_info_out:
                    "info:\n  description: \"\"\n  driver: btrfs\n  name: default\n  space used: 1000\n  total space: 10000\n"
                        .to_string(),
                pool_size_code: 0,
                pool_size_out: "20GiB\n".to_string(),
                bash_code: 0,
                bash_stdout: "ok\n".to_string(),
                bash_stderr: String::new(),
            }
        }
    }

    impl CommandRunner for ParallelRunner {
        fn run(&self, program: &str, args: &[&str]) -> CommandOutput {
            if program == "incus" && args.first() == Some(&"list") {
                CommandOutput {
                    exit_code: self.list_code,
                    std_out: self.list_json.clone(),
                    std_err: self.list_stderr.clone(),
                }
            } else if program == "incus" && args.first() == Some(&"image") {
                CommandOutput {
                    exit_code: self.image_code,
                    std_out: self.image_json.clone(),
                    std_err: String::new(),
                }
            } else if program == "incus" && args.first() == Some(&"storage") {
                if args.get(1) == Some(&"get") {
                    CommandOutput {
                        exit_code: self.pool_size_code,
                        std_out: self.pool_size_out.clone(),
                        std_err: String::new(),
                    }
                } else {
                    let code = if args.contains(&"--bytes") {
                        self.pool_bytes_code
                    } else {
                        self.pool_plain_code
                    };
                    CommandOutput {
                        exit_code: code,
                        std_out: self.pool_info_out.clone(),
                        std_err: String::new(),
                    }
                }
            } else {
                CommandOutput {
                    exit_code: self.bash_code,
                    std_out: self.bash_stdout.clone(),
                    std_err: self.bash_stderr.clone(),
                }
            }
        }

        fn socket_writable(&self, _path: &str) -> bool {
            true
        }
    }

    #[test]
    fn parallel_fetch_covers_catalog_pool_flags_and_list_failures() {
        let runner = ParallelRunner::new("[]");
        let full = Engine::fetch_snapshot_parallel(&runner, true, true).expect("full fetch");
        assert!(full.include_catalog);
        assert!(full.include_pool);
        assert!(!full.images_json.is_empty());
        assert!(full.storage_info_text.contains("driver: btrfs"));
        assert_eq!(full.pool_size_text, "20GiB");

        let list_only = Engine::fetch_snapshot_parallel(&runner, false, false).expect("list only");
        assert!(!list_only.include_catalog);
        assert!(!list_only.include_pool);
        assert!(list_only.images_json.is_empty());
        assert!(list_only.storage_info_text.is_empty());
        assert!(list_only.pool_size_text.is_empty());

        let mut degraded = ParallelRunner::new("[]");
        degraded.image_code = 1;
        degraded.pool_bytes_code = 1;
        degraded.pool_size_code = 1;
        let raw = Engine::fetch_snapshot_parallel(&degraded, true, true).expect("degraded fetch");
        assert!(raw.images_json.is_empty());
        assert!(raw.storage_info_text.contains("driver: btrfs"));
        assert!(raw.pool_size_text.is_empty());

        degraded.list_code = 1;
        degraded.list_stderr = "socket missing".to_string();
        let err = Engine::fetch_snapshot_parallel(&degraded, true, true)
            .expect_err("list failure must surface");
        assert!(err.to_string().contains("socket missing"));

        degraded.list_stderr.clear();
        let err = Engine::fetch_snapshot_parallel(&degraded, false, false)
            .expect_err("empty stderr still fails");
        assert!(err.to_string().contains("not reachable"));
    }

    #[test]
    fn apply_snapshot_covers_incremental_parse_alerts_and_catalog_fallback() {
        let (dir, mut engine) = make_test_engine("apply-branches");
        // A custom catalog must differ from the built-in fallback, otherwise
        // clearing it cannot change the catalog.
        engine.config.os_catalog.truncate(1);
        let list = r#"[{"name":"busy","type":"container","status":"Running","config":{},"expanded_devices":{},"snapshots":[],"state":{"disk":{"root":{"usage":9500000000,"total":10000000000}}}}]"#;
        let runner = ParallelRunner::new(list);
        let raw = Engine::fetch_snapshot_parallel(&runner, true, true).expect("fetch");

        let ctx = RefreshContext {
            track_cpu_and_net: true,
            force_reparse: true,
            disk_warn_percent: 80,
            disk_critical_percent: 95,
            compute_pool_quotas: true,
            ..RefreshContext::default()
        };
        let first = engine.apply_snapshot(&raw, &ctx).expect("forced reparse");
        assert!(first.list_parsed);
        assert!(first.environments_changed);
        assert_eq!(engine.environments[0].disk_alert_level, 2);
        assert!(engine.counter_state.last_list_hash.is_some());

        // Same payload with incremental parsing must not reparse the list but
        // still refresh root file access because environments are present.
        let incremental = RefreshContext {
            track_cpu_and_net: true,
            ..RefreshContext::default()
        };
        let second = engine
            .apply_snapshot(&raw, &incremental)
            .expect("incremental");
        assert!(!second.environments_changed);

        // An empty catalog falls back to the built-in image catalog.
        engine.config.os_catalog.clear();
        let fallback = engine
            .apply_snapshot(&raw, &incremental)
            .expect("catalog fallback");
        assert!(fallback.catalog_changed);
        assert!(!engine.os_catalog.is_empty());

        // Incremental parsing of a broken payload still returns a typed error.
        let broken = RawSnapshot {
            list_json: b"{broken".to_vec(),
            include_catalog: false,
            include_pool: false,
            ..RawSnapshot::default()
        };
        let err = engine
            .apply_snapshot(&broken, &incremental)
            .expect_err("broken incremental payload");
        assert!(matches!(err, EngineError::InvalidJson { .. }));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_script_blocking_records_failed_stderr_and_history_loads_are_lazy() {
        let (dir, mut engine) = make_test_engine("failed-script");
        let mut runner = ParallelRunner::new("[]");
        runner.bash_code = 1;
        runner.bash_stdout = "partial\n".to_string();
        runner.bash_stderr = "fatal\n".to_string();

        let code = engine.run_script_blocking(&runner, "Failing op", "dev", "false");
        assert_eq!(code, 1);
        let entry = &engine.cached_operation_history()[0];
        assert_eq!(entry["status"], "failed");
        assert_eq!(entry["exitCode"], 1);
        let log = crate::history::read_operation_log(
            &engine.paths.state_dir,
            entry["id"].as_str().unwrap_or(""),
            false,
        )
        .unwrap_or_default();
        assert!(log.contains("partial\nfatal"), "unexpected log: {log}");

        let (dir2, mut lazy_reader) = make_test_engine("lazy-history");
        record_operation_history(&RecordOperationParams {
            state_dir: &lazy_reader.paths.state_dir,
            max_entries: 50,
            description: "On disk",
            env_name: "dev",
            status: "success",
            exit_code: 0,
            started_at_iso: "",
            log_bytes: b"done\n",
            reason: "",
            secret_values: &[],
        })
        .expect("seed history");
        assert_eq!(lazy_reader.operation_history().len(), 1);

        let (dir3, mut lazy_ack) = make_test_engine("lazy-ack");
        assert!(lazy_ack.acknowledge_history().is_none());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
        let _ = fs::remove_dir_all(&dir3);
    }
}
