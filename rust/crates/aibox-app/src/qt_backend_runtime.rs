use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use cxx_qt::CxxQtType;
use cxx_qt_lib::{QString, QUrl};

use aibox_core::engine::Engine;
use aibox_core::health::pool::StoragePoolInfo;
use aibox_core::incus::catalog::catalog_for_entries;
use aibox_core::incus::demo::build_demo_state_now;
use aibox_core::incus::list::{environment_by_name, Environment};
use aibox_core::util::paths::{clean_path, find_executable};

use crate::qt_backend::{qobject, QListQVariant, QMapQStringQVariant};
use crate::qt_convert::{
    json_array_to_qvariant_list, json_object_to_qvariant_map, serialize_to_qvariant_list,
};

const STATUS_CLEAR_DELAY_MS: u64 = 3000;

/// One environment resolved from the data source that owns it.
///
/// Demo mode keeps QML-shaped JSON in `demo_environments` and leaves
/// `engine.environments` empty, so lifecycle invokables cannot read the engine
/// directly. They resolve their target once through `lifecycle_target` and then
/// only branch on the variant to decide which side effects are safe.
pub(crate) enum LifecycleTarget {
    Demo(DemoLifecycleFacts),
    Live(Box<Environment>),
}

/// The demo entry fields lifecycle invokables read before mutating demo data.
pub(crate) struct DemoLifecycleFacts {
    is_running: bool,
    is_template: bool,
    network_mode: String,
    network_allowlist: String,
    env_type: String,
    workspace_path: String,
}

impl LifecycleTarget {
    pub(crate) fn is_running(&self) -> bool {
        match self {
            LifecycleTarget::Demo(facts) => facts.is_running,
            LifecycleTarget::Live(environment) => environment.running,
        }
    }

    pub(crate) fn is_template(&self) -> bool {
        match self {
            LifecycleTarget::Demo(facts) => facts.is_template,
            LifecycleTarget::Live(environment) => environment.is_template,
        }
    }

    pub(crate) fn network_mode(&self) -> &str {
        match self {
            LifecycleTarget::Demo(facts) => &facts.network_mode,
            LifecycleTarget::Live(environment) => &environment.network_mode,
        }
    }

    pub(crate) fn network_allowlist(&self) -> &str {
        match self {
            LifecycleTarget::Demo(facts) => &facts.network_allowlist,
            LifecycleTarget::Live(environment) => &environment.network_allowlist,
        }
    }

    pub(crate) fn env_type(&self) -> &str {
        match self {
            LifecycleTarget::Demo(facts) => &facts.env_type,
            LifecycleTarget::Live(environment) => &environment.env_type,
        }
    }

    pub(crate) fn workspace_path(&self) -> &str {
        match self {
            LifecycleTarget::Demo(facts) => &facts.workspace_path,
            LifecycleTarget::Live(environment) => &environment.workspace_path,
        }
    }

    /// Container-side mount path of the shared folder.
    pub(crate) fn workspace_mount_path(&self) -> &str {
        match self {
            LifecycleTarget::Demo(_) => aibox_core::util::paths::CONTAINER_WORKSPACE_PATH,
            LifecycleTarget::Live(environment) => &environment.workspace_mount_path,
        }
    }

    /// True for environments with the `<env>/home` + `<env>/root` layout.
    pub(crate) fn is_home_layout(&self) -> bool {
        match self {
            LifecycleTarget::Demo(_) => false,
            LifecycleTarget::Live(environment) => environment.is_home_layout,
        }
    }

    /// Storage pool of the instance root disk, used to locate its rootfs.
    /// AIBox keeps every root disk on the `default` pool, which also covers
    /// instances that report no explicit pool.
    pub(crate) fn root_pool(&self) -> &str {
        match self {
            LifecycleTarget::Demo(_) => "default",
            LifecycleTarget::Live(environment) if environment.root_pool.trim().is_empty() => {
                "default"
            }
            LifecycleTarget::Live(environment) => &environment.root_pool,
        }
    }
}

impl cxx_qt::Initialize for qobject::Backend {
    fn initialize(self: Pin<&mut Self>) {}
}

impl qobject::Backend {
    pub fn templates(&self) -> QListQVariant {
        self.templates_cache.clone()
    }

    /// Display-only grouping for the environment list. Read straight from the
    /// config so the list organization cannot drift from what is on disk.
    pub fn environment_groups(&self) -> QListQVariant {
        serialize_to_qvariant_list(&self.engine.config.environment_groups)
    }

    pub fn recent_failed_history_count(&self) -> i32 {
        self.engine.recent_failed_history_count()
    }

    pub fn backups_dir_path(&self) -> QString {
        QString::from(
            aibox_core::backup::backups_dir_path(&self.engine.config.os_storage_path).as_str(),
        )
    }

    pub fn secrets_list(&self) -> QListQVariant {
        self.secrets_list_cache.clone()
    }

    pub fn configure(mut self: Pin<&mut Self>, path: &QString, project_mode: bool) {
        let path_str = path.to_string();
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| ".".to_string());
        let path_opt = if path_str.trim().is_empty() {
            None
        } else {
            Some(path_str.as_str())
        };
        let demo_mode = std::env::var("AIBOX_DEMO_MODE")
            .map(|v| v.trim() == "1")
            .unwrap_or(false);
        let mut engine = Engine::new(path_opt, project_mode, &cwd);
        engine.secrets.reload_secrets(demo_mode);

        let remember_system_location = !project_mode && path_opt.is_none();
        {
            let mut rust = self.as_mut().rust_mut();
            rust.engine = engine;
            rust.project_mode = project_mode;
            rust.remember_system_location = remember_system_location;
            rust.demo_mode = demo_mode;
        }

        self.as_mut().sync_config_properties();
        self.as_mut().rebuild_os_catalog();
        self.as_mut().reconfigure_task_watch();

        {
            let mut rust = self.as_mut().rust_mut();
            rust.engine.reload_history();
            let seen_id = rust.engine.history_seen_id().to_string();
            let q_hist = json_array_to_qvariant_list(rust.engine.cached_operation_history());
            rust.history_seen_id = seen_id;
            rust.operation_history = q_hist;
        }
        self.as_mut().operation_history_changed();

        if let Ok(index_str) = std::env::var("AIBOX_SELECT_INDEX") {
            if let Ok(index) = index_str.trim().parse::<i32>() {
                self.as_mut().set_selected_index(index);
            }
        }

        if self.demo_mode {
            {
                let mut rust = self.as_mut().rust_mut();
                rust.engine.config.first_run_completed = true;
                rust.first_run = false;
            }
            self.as_mut().first_run_changed();
            self.as_mut().load_demo_data();
            return;
        }

        if !self.first_run {
            let _ = std::fs::create_dir_all(&self.engine.config.workspace_base);
            let _ = std::fs::create_dir_all(&self.engine.config.os_storage_path);
            let _ = std::fs::create_dir_all(&self.engine.paths.state_dir);
            self.as_mut().refresh_backups();
            self.as_mut().refresh_recorded_sessions();
        }

        if find_executable("incus").is_some() {
            self.as_mut().start_background_workers();
            self.as_mut().refresh();
        }
        self.as_mut().attach_existing_task();
    }

    pub(crate) fn rebuild_os_catalog(mut self: Pin<&mut Self>) {
        let downloading = self.downloading_os_id.to_string();
        let default_os = QString::from(self.engine.config.default_os_id.as_str());
        let catalog = catalog_for_entries(
            &self.engine.config.os_catalog,
            &self.last_images_json,
            &downloading,
            &self.engine.config.os_storage_path,
        );
        let q_catalog = serialize_to_qvariant_list(&catalog);
        {
            let mut rust = self.as_mut().rust_mut();
            rust.default_os_id = default_os;
            rust.engine.os_catalog = catalog;
            rust.os_catalog = q_catalog;
        }
        self.as_mut().os_catalog_changed();
    }

    fn load_demo_data(mut self: Pin<&mut Self>) {
        let state = build_demo_state_now(self.record_sessions, &self.engine.config.os_storage_path);
        let q_envs = json_array_to_qvariant_list(&state.environments);
        let count = state.environments.len() as i32;
        let q_history = json_array_to_qvariant_list(&state.operation_history);
        let q_backups = json_array_to_qvariant_list(&state.backup_archives);
        let q_pool = match &state.pool_info {
            serde_json::Value::Object(map) => json_object_to_qvariant_map(map),
            _ => QMapQStringQVariant::default(),
        };
        let q_sessions = json_array_to_qvariant_list(&state.recorded_sessions);

        {
            let mut rust = self.as_mut().rust_mut();
            rust.demo_environments = state.environments;
            rust.engine.pool_info = StoragePoolInfo {
                valid: state.pool_valid,
                name: state.pool_name,
                driver: state.pool_driver,
                used_bytes: state.pool_used_bytes,
                total_bytes: state.pool_total_bytes,
                used_percent: state.pool_used_percent,
                size_text: state.pool_size_text,
                resizable: state.pool_resizable,
            };
            if rust.engine.secrets.secrets.is_empty() {
                rust.engine.secrets.secrets = state.default_secrets;
            }
            rust.engine.set_history_cache(state.operation_history);
            rust.environments = q_envs;
            rust.count = count;
            rust.operation_history = q_history;
            rust.backup_archives = q_backups;
            rust.pool_info = q_pool;
            rust.recorded_sessions = q_sessions;
            rust.rebuild_secrets_list_cache();
            rust.rebuild_templates_cache();
            rust.rebuild_selected_environment_cache();
        }

        self.as_mut().environments_changed();
        self.as_mut().count_changed();
        self.as_mut().selected_index_changed();
        self.as_mut().operation_history_changed();
        self.as_mut().backup_archives_changed();
        self.as_mut().pool_info_changed();
        self.as_mut().recorded_sessions_changed();
        self.as_mut().secrets_changed();
        self.as_mut().refresh_stale_report();
    }

    pub(crate) fn set_status_message(mut self: Pin<&mut Self>, message: &str) {
        {
            let mut rust = self.as_mut().rust_mut();
            rust.status_message = QString::from(message);
        }
        self.as_mut().status_message_changed();
    }

    pub(crate) fn set_error_message(mut self: Pin<&mut Self>, message: &str) {
        {
            let mut rust = self.as_mut().rust_mut();
            rust.error_message = QString::from(message);
        }
        self.as_mut().error_message_changed();
    }

    pub(crate) fn copy_text_with_status(
        mut self: Pin<&mut Self>,
        text: &str,
        status_message: &str,
    ) -> bool {
        if text.is_empty() {
            return false;
        }
        let q_text = QString::from(text);
        if !qobject::aibox_clipboard_set_text(&q_text) {
            return false;
        }
        self.as_mut().set_status_message(status_message);
        self.as_mut()
            .schedule_status_clear(Duration::from_millis(STATUS_CLEAR_DELAY_MS));
        true
    }

    pub(crate) fn workspace_path_for(&self, name: &str) -> String {
        let pairs: Vec<(&str, &str)> = self
            .engine
            .environments
            .iter()
            .map(|e| (e.name.as_str(), e.workspace_path.as_str()))
            .collect();
        aibox_core::util::paths::workspace_path_for(
            &self.engine.config.workspace_base,
            &pairs,
            name,
        )
    }

    /// Names used for uniqueness checks. Demo mode fills `demo_environments`
    /// without touching `engine.environments`, so both sources must be read or
    /// duplicate names silently pass backend validation in the demo.
    pub(crate) fn existing_environment_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .engine
            .environments
            .iter()
            .map(|environment| environment.name.clone())
            .collect();
        for environment in &self.demo_environments {
            if let Some(name) = environment.get("name").and_then(|value| value.as_str()) {
                if !names.iter().any(|existing| existing == name) {
                    names.push(name.to_string());
                }
            }
        }
        names
    }

    /// Resolves the environment a lifecycle invokable acts on.
    ///
    /// Demo mode fills `demo_environments` instead of `engine.environments`, so
    /// looking up the engine directly reports "not found" for every demo
    /// environment. This is the single place that picks the active source.
    pub(crate) fn lifecycle_target(&self, name: &str) -> Option<LifecycleTarget> {
        if name.is_empty() {
            return None;
        }
        if self.demo_mode {
            let entry = self.demo_environments.iter().find(|environment| {
                environment.get("name").and_then(|value| value.as_str()) == Some(name)
            })?;
            let text = |key: &str| {
                entry
                    .get(key)
                    .and_then(|value| value.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            return Some(LifecycleTarget::Demo(DemoLifecycleFacts {
                is_running: entry
                    .get("running")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false),
                is_template: entry
                    .get("isTemplate")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false),
                network_mode: text("networkMode"),
                network_allowlist: text("networkAllowlist"),
                env_type: text("type"),
                workspace_path: text("workspacePath"),
            }));
        }
        environment_by_name(&self.engine.environments, name)
            .map(|environment| LifecycleTarget::Live(Box::new(environment.clone())))
    }

    /// Applies a demo-mode lifecycle mutation to `demo_environments`.
    ///
    /// Demo actions must not run Incus commands or touch the state dir, so they
    /// mutate the QML-shaped demo data and let the caller resync with
    /// `sync_demo_environments`.
    pub(crate) fn mutate_demo_environment(
        mut self: Pin<&mut Self>,
        name: &str,
        mutate: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
    ) -> bool {
        let mut rust = self.as_mut().rust_mut();
        let Some(environment) = rust.demo_environments.iter_mut().find(|environment| {
            environment.get("name").and_then(|value| value.as_str()) == Some(name)
        }) else {
            return false;
        };
        let Some(object) = environment.as_object_mut() else {
            return false;
        };
        mutate(object);
        true
    }

    /// Duplicates a demo environment entry so a demo-mode clone shows up.
    pub(crate) fn clone_demo_environment(
        mut self: Pin<&mut Self>,
        source: &str,
        new_name: &str,
        start_after: bool,
    ) -> bool {
        let mut rust = self.as_mut().rust_mut();
        let Some(mut entry) = rust
            .demo_environments
            .iter()
            .find(|environment| {
                environment.get("name").and_then(|value| value.as_str()) == Some(source)
            })
            .cloned()
        else {
            return false;
        };
        let Some(object) = entry.as_object_mut() else {
            return false;
        };
        object.insert("name".into(), serde_json::json!(new_name));
        object.insert("running".into(), serde_json::json!(start_after));
        object.insert(
            "status".into(),
            serde_json::json!(if start_after { "RUNNING" } else { "STOPPED" }),
        );
        rust.demo_environments.push(entry);
        true
    }

    pub fn set_selected_index(mut self: Pin<&mut Self>, index: i32) {
        if index == self.selected_index {
            return;
        }
        {
            let mut rust = self.as_mut().rust_mut();
            rust.selected_index = index;
            rust.rebuild_selected_environment_cache();
        }
        self.as_mut().selected_index_changed();
    }

    pub fn primary_action(mut self: Pin<&mut Self>) {
        let selected = if self.selected_index >= 0 {
            if self.demo_mode {
                self.demo_environments
                    .get(self.selected_index as usize)
                    .and_then(|value| {
                        let is_template = value
                            .get("isTemplate")
                            .and_then(|flag| flag.as_bool())
                            .unwrap_or(false);
                        if is_template {
                            None
                        } else {
                            value
                                .get("name")
                                .and_then(|name| name.as_str())
                                .map(str::to_string)
                        }
                    })
            } else {
                self.engine
                    .selected_environment(self.selected_index)
                    .filter(|env| !env.is_template)
                    .map(|env| env.name.clone())
            }
        } else {
            None
        };
        if let Some(env_name) = selected {
            let name = QString::from(env_name.as_str());
            self.as_mut().enter_environment(&name);
        }
    }

    pub fn clear_error(mut self: Pin<&mut Self>) {
        if !self.error_message.is_empty() {
            {
                let mut rust = self.as_mut().rust_mut();
                rust.error_message = QString::default();
            }
            self.as_mut().error_message_changed();
        }
    }

    pub fn path_to_url(&self, path: &QString) -> QUrl {
        let raw = path.to_string();
        let home = aibox_core::util::paths::home_dir()
            .to_string_lossy()
            .to_string();
        let normalized = if raw.trim().is_empty() {
            home.clone()
        } else {
            clean_path(&raw)
        };
        let resolved = aibox_core::util::paths::nearest_existing_path(Path::new(&normalized))
            .map(|existing| existing.to_string_lossy().into_owned())
            .filter(|existing| !existing.is_empty() && Path::new(existing).exists())
            .unwrap_or(home);
        QUrl::from_local_file(&QString::from(resolved.as_str()))
    }

    pub fn local_path(&self, url: &QUrl) -> QString {
        url.to_local_file().unwrap_or_default()
    }

    pub fn environment_secrets_store_path(&self, env_name: &QString) -> QString {
        QString::from(
            aibox_core::secrets::store::environment_secrets_store_path(
                &self.engine.secrets.secrets_path,
                &env_name.to_string(),
            )
            .as_str(),
        )
    }

    pub fn admin_fix_command(&self, message: &QString) -> QString {
        QString::from(aibox_core::task::files::admin_fix_command(&message.to_string()).as_str())
    }
}
