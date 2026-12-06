use std::path::Path;
use std::pin::Pin;

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::{QString, QStringList};

use aibox_core::display::host_uid;
use aibox_core::incus::list::environment_by_name;
use aibox_core::network::acl::build_allowlist_refresh_if_needed;
use aibox_core::network::allowlist::SystemResolver;
use aibox_core::provision::clone::{prepare_clone_environment, CloneEnvironmentRequest};
use aibox_core::provision::create::{prepare_create_environment, CreateEnvironmentRequest};
use aibox_core::provision::lifecycle::{
    format_ai_exec_command, prepare_set_environment_template, prepare_toggle_start_stop,
    ToggleStartStopRequest,
};
use aibox_core::provision::resources::{
    is_os_image_cached_on_disk, prepare_download_os_image, prepare_prefetch_os_image,
    prepare_remove_os_image, prepare_update_resources, UpdateResourcesRequest,
};
use aibox_core::provision::user::NewUserSpec;
use aibox_core::provision::{
    has_resolvable_allowlist_hostnames, is_vm_environment_type, ResourceQuotasSpec,
};
use aibox_core::snapshot::auto::{decide_auto_snapshot, AutoSnapshotRequest};
use aibox_core::task::lock::is_task_lock_active;
use aibox_core::util::paths::CONTAINER_WORKSPACE_PATH;
use aibox_core::util::time::{now_compact_stamp, now_epoch_secs};

use crate::qt_backend::{find_executable, qobject};
use crate::qt_backend_runtime::LifecycleTarget;
use crate::qt_backend_task::NoopResolver;

impl qobject::Backend {
    #[allow(clippy::too_many_arguments)]
    pub fn create_environment(
        mut self: Pin<&mut Self>,
        name: &QString,
        os_id: &QString,
        preset: &QString,
        disk_gib: &QString,
        ram_gib: &QString,
        cpu_cores: i32,
        process_limit: &QString,
        io_limit: &QString,
        swap_limit: &QString,
        workspace_parent: &QString,
        create_user: bool,
        login_user: &QString,
        user_sudo: bool,
        tool_packs: &QStringList,
    ) {
        let existing_names = self.existing_environment_names();
        let new_user = if create_user {
            Some(NewUserSpec {
                name: login_user.to_string(),
                has_sudo: user_sudo,
                preferred_uid: host_uid(),
            })
        } else {
            None
        };
        let raw_name = name.to_string();
        let os_id_text = os_id.to_string();
        let preset_text = preset.to_string();
        let disk_quota_spec = disk_gib.to_string();
        let ram_limit_spec = ram_gib.to_string();
        let process_limit_text = process_limit.to_string();
        let io_limit_text = io_limit.to_string();
        let swap_limit_text = swap_limit.to_string();
        let workspace_parent_text = workspace_parent.to_string();
        let tool_pack_ids: Vec<String> = tool_packs.iter().map(|pack| pack.to_string()).collect();

        let plan = match prepare_create_environment(&CreateEnvironmentRequest {
            is_busy: *self.busy(),
            raw_name: &raw_name,
            existing_names: &existing_names,
            os_id: &os_id_text,
            os_catalog: &self.engine.config.os_catalog,
            preset_id: &preset_text,
            default_preset_id: &self.engine.config.default_preset_id,
            presets: &self.engine.config.presets,
            quotas: ResourceQuotasSpec {
                cpu_cores,
                ram_limit_spec: &ram_limit_spec,
                disk_quota_spec: &disk_quota_spec,
                process_limit: &process_limit_text,
                io_limit: &io_limit_text,
                swap_limit: &swap_limit_text,
            },
            workspace_parent: &workspace_parent_text,
            workspace_base: &self.engine.config.workspace_base,
            os_storage_path: &self.engine.config.os_storage_path,
            new_user: new_user.as_ref(),
            tool_packs: &tool_pack_ids,
        }) {
            Ok(plan) => plan,
            Err(err) => {
                self.as_mut().set_error_message(&err.to_string());
                return;
            }
        };

        self.as_mut()
            .run_shell_task(&plan.title, &plan.script, &plan.name, &plan.name);
    }

    pub fn clone_environment_simple(
        self: Pin<&mut Self>,
        source_name: &QString,
        new_name: &QString,
    ) {
        let empty = QString::default();
        self.clone_environment(
            source_name,
            new_name,
            &empty,
            &empty,
            0,
            false,
            &empty,
            &empty,
            &empty,
            &empty,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn clone_environment(
        mut self: Pin<&mut Self>,
        source_name: &QString,
        new_name: &QString,
        disk_gib: &QString,
        ram_gib: &QString,
        cpu_cores: i32,
        start_after: bool,
        process_limit: &QString,
        io_limit: &QString,
        swap_limit: &QString,
        workspace_parent: &QString,
    ) {
        let is_busy = *self.busy();
        let source_name_text = source_name.to_string();
        let source_target = self.lifecycle_target(&source_name_text);
        let does_source_exist = source_target.is_some();
        let source_network_mode = source_target
            .as_ref()
            .map(|target| target.network_mode().to_string())
            .unwrap_or_default();
        let source_network_allowlist = source_target
            .as_ref()
            .map(|target| target.network_allowlist().to_string())
            .unwrap_or_default();
        let source_environment_type = source_target
            .as_ref()
            .map(|target| target.env_type().to_string())
            .unwrap_or_default();
        let source_workspace_path = source_target
            .as_ref()
            .map(|target| target.workspace_path().to_string())
            .unwrap_or_default();
        let source_container_workspace_path = source_target
            .as_ref()
            .map(|target| target.workspace_mount_path().to_string())
            .unwrap_or_else(|| CONTAINER_WORKSPACE_PATH.to_string());
        let source_is_home_layout = source_target
            .as_ref()
            .is_some_and(|target| target.is_home_layout());
        let existing_names = self.existing_environment_names();
        let raw_new_name = new_name.to_string();
        let disk_quota_spec = disk_gib.to_string();
        let ram_limit_spec = ram_gib.to_string();
        let process_limit_text = process_limit.to_string();
        let io_limit_text = io_limit.to_string();
        let swap_limit_text = swap_limit.to_string();
        let workspace_parent_text = workspace_parent.to_string();
        let workspace_base = self.engine.config.workspace_base.clone();

        let needs_dns_resolution = !is_busy
            && !self.demo_mode
            && does_source_exist
            && has_resolvable_allowlist_hostnames(&source_network_mode, &source_network_allowlist);

        if !needs_dns_resolution {
            let plan = match prepare_clone_environment(
                &CloneEnvironmentRequest {
                    is_busy,
                    source_name: &source_name_text,
                    does_source_exist,
                    source_network_mode: &source_network_mode,
                    source_network_allowlist: &source_network_allowlist,
                    source_environment_type: &source_environment_type,
                    source_workspace_path: &source_workspace_path,
                    source_container_workspace_path: &source_container_workspace_path,
                    source_is_home_layout,
                    raw_new_name: &raw_new_name,
                    existing_names: &existing_names,
                    quotas: ResourceQuotasSpec {
                        cpu_cores,
                        ram_limit_spec: &ram_limit_spec,
                        disk_quota_spec: &disk_quota_spec,
                        process_limit: &process_limit_text,
                        io_limit: &io_limit_text,
                        swap_limit: &swap_limit_text,
                    },
                    should_start_after: start_after,
                    workspace_parent: &workspace_parent_text,
                    workspace_base: &workspace_base,
                },
                &NoopResolver,
            ) {
                Ok(plan) => plan,
                Err(err) => {
                    self.as_mut().set_error_message(&err.to_string());
                    return;
                }
            };

            if self.demo_mode {
                self.as_mut().clone_demo_environment(
                    &source_name_text,
                    &plan.new_name,
                    start_after,
                );
                self.as_mut().sync_demo_environments();
                self.as_mut().set_status_message(&format!(
                    "[Demo] Cloned '{}' to '{}'.",
                    source_name_text, plan.new_name
                ));
                return;
            }

            self.as_mut()
                .run_shell_task(&plan.title, &plan.script, &plan.new_name, &plan.new_name);
            return;
        }

        self.as_mut()
            .set_busy(true, "Resolving network allowlist...");
        let preflight_generation = self
            .preflight_generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            .wrapping_add(1);
        let qt_thread = self.qt_thread();
        std::thread::spawn(move || {
            let resolver = SystemResolver;
            let plan_result = prepare_clone_environment(
                &CloneEnvironmentRequest {
                    is_busy: false,
                    source_name: &source_name_text,
                    does_source_exist,
                    source_network_mode: &source_network_mode,
                    source_network_allowlist: &source_network_allowlist,
                    source_environment_type: &source_environment_type,
                    source_workspace_path: &source_workspace_path,
                    source_container_workspace_path: &source_container_workspace_path,
                    source_is_home_layout,
                    raw_new_name: &raw_new_name,
                    existing_names: &existing_names,
                    quotas: ResourceQuotasSpec {
                        cpu_cores,
                        ram_limit_spec: &ram_limit_spec,
                        disk_quota_spec: &disk_quota_spec,
                        process_limit: &process_limit_text,
                        io_limit: &io_limit_text,
                        swap_limit: &swap_limit_text,
                    },
                    should_start_after: start_after,
                    workspace_parent: &workspace_parent_text,
                    workspace_base: &workspace_base,
                },
                &resolver,
            );
            let _ = qt_thread.queue(move |mut backend| {
                if backend
                    .preflight_generation
                    .load(std::sync::atomic::Ordering::Acquire)
                    != preflight_generation
                    || !*backend.busy()
                {
                    return;
                }
                backend.as_mut().set_busy(false, "");
                match plan_result {
                    Ok(plan) => {
                        backend.as_mut().run_shell_task(
                            &plan.title,
                            &plan.script,
                            &plan.new_name,
                            &plan.new_name,
                        );
                    }
                    Err(err) => {
                        backend.as_mut().set_error_message(&err.to_string());
                    }
                }
            });
        });
    }

    pub fn toggle_start_stop(mut self: Pin<&mut Self>, name: &QString) {
        let environment_name = name.to_string();
        if environment_name.is_empty() || *self.busy() {
            return;
        }
        let Some(target) = self.lifecycle_target(&environment_name) else {
            return;
        };
        if target.is_template() {
            self.as_mut().set_error_message(
                "Cannot start or stop a template. Clone it to a new environment first.",
            );
            return;
        }
        if self.demo_mode {
            let now_running = !target.is_running();
            self.as_mut()
                .mutate_demo_environment(&environment_name, |environment| {
                    environment.insert("running".into(), serde_json::json!(now_running));
                    environment.insert(
                        "status".into(),
                        serde_json::json!(if now_running { "RUNNING" } else { "STOPPED" }),
                    );
                });
            self.as_mut().sync_demo_environments();
            self.as_mut().set_status_message(&format!(
                "[Demo] {} environment '{environment_name}'.",
                if now_running { "Started" } else { "Stopped" }
            ));
            return;
        }
        let LifecycleTarget::Live(environment) = target else {
            return;
        };

        let auto_snapshot_snippet = if environment.running {
            String::new()
        } else {
            let workspace_path = if environment.workspace_path.is_empty() {
                self.workspace_path_for(&environment_name)
            } else {
                environment.workspace_path.clone()
            };
            let now_stamp = now_compact_stamp();
            decide_auto_snapshot(&AutoSnapshotRequest {
                environment_name: &environment_name,
                is_template: environment.is_template,
                is_auto_snapshot_enabled: environment.auto_snapshot_enabled,
                snapshots: &environment.snapshots,
                workspace_path: &workspace_path,
                is_workspace_snapshot_enabled: environment.workspace_snapshot_enabled,
                keep_count: self.engine.config.auto_snapshot_keep,
                last_attempt_epoch: None,
                now_epoch: now_epoch_secs(),
                now_local_stamp: &now_stamp,
            })
            .unwrap_or_default()
        };
        let session_bridge_script = if environment.running {
            String::new()
        } else {
            self.session_bridge_script_for_env(&environment_name)
        };
        let session_teardown_script = if environment.running {
            self.dbus_stop_script_for_env(&environment_name)
        } else {
            String::new()
        };

        let needs_dns_resolution = !self.demo_mode
            && !environment.is_template
            && !environment.running
            && has_resolvable_allowlist_hostnames(
                &environment.network_mode,
                &environment.network_allowlist,
            );

        if !needs_dns_resolution {
            let allowlist_refresh_snippet = if !environment.is_template && !environment.running {
                build_allowlist_refresh_if_needed(
                    &environment_name,
                    &environment.network_mode,
                    &environment.network_allowlist,
                    environment.egress_recording,
                    &NoopResolver,
                )
            } else {
                String::new()
            };

            let plan = match prepare_toggle_start_stop(&ToggleStartStopRequest {
                environment_name: &environment_name,
                is_template: environment.is_template,
                is_running: environment.running,
                auto_snapshot_snippet: &auto_snapshot_snippet,
                allowlist_refresh_snippet: &allowlist_refresh_snippet,
                session_bridge_script: &session_bridge_script,
                session_teardown_script: &session_teardown_script,
            }) {
                Ok(plan) => plan,
                Err(err) => {
                    self.as_mut().set_error_message(&err.to_string());
                    return;
                }
            };
            self.as_mut()
                .run_shell_task(&plan.title, &plan.script, "", &environment_name);
            return;
        }

        let network_mode = environment.network_mode.clone();
        let network_allowlist = environment.network_allowlist.clone();
        let egress_recording = environment.egress_recording;
        let is_template = environment.is_template;
        let is_running = environment.running;
        self.as_mut()
            .set_busy(true, "Resolving network allowlist...");
        let preflight_generation = self
            .preflight_generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            .wrapping_add(1);
        let qt_thread = self.qt_thread();
        std::thread::spawn(move || {
            let resolver = SystemResolver;
            let allowlist_refresh_snippet = build_allowlist_refresh_if_needed(
                &environment_name,
                &network_mode,
                &network_allowlist,
                egress_recording,
                &resolver,
            );
            let plan_result = prepare_toggle_start_stop(&ToggleStartStopRequest {
                environment_name: &environment_name,
                is_template,
                is_running,
                auto_snapshot_snippet: &auto_snapshot_snippet,
                allowlist_refresh_snippet: &allowlist_refresh_snippet,
                session_bridge_script: &session_bridge_script,
                session_teardown_script: &session_teardown_script,
            });
            let _ = qt_thread.queue(move |mut backend| {
                if backend
                    .preflight_generation
                    .load(std::sync::atomic::Ordering::Acquire)
                    != preflight_generation
                    || !*backend.busy()
                {
                    return;
                }
                backend.as_mut().set_busy(false, "");
                match plan_result {
                    Ok(plan) => {
                        backend.as_mut().run_shell_task(
                            &plan.title,
                            &plan.script,
                            "",
                            &environment_name,
                        );
                    }
                    Err(err) => {
                        backend.as_mut().set_error_message(&err.to_string());
                    }
                }
            });
        });
    }

    pub fn set_environment_template(mut self: Pin<&mut Self>, name: &QString, is_template: bool) {
        let environment_name = name.to_string();
        if environment_name.is_empty() || *self.busy() {
            return;
        }
        let is_running = environment_by_name(&self.engine.environments, &environment_name)
            .is_some_and(|environment| environment.running);
        let session_teardown_script = if is_template && is_running {
            self.dbus_stop_script_for_env(&environment_name)
        } else {
            String::new()
        };
        let plan = prepare_set_environment_template(
            &environment_name,
            is_running,
            is_template,
            &session_teardown_script,
        );
        self.as_mut()
            .run_shell_task(&plan.title, &plan.script, "", &environment_name);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_environment_resources(
        mut self: Pin<&mut Self>,
        name: &QString,
        cpu_cores: i32,
        ram_gib: &QString,
        disk_gib: &QString,
        process_limit: &QString,
        io_limit: &QString,
        swap_limit: &QString,
    ) -> QString {
        let environment_name = name.to_string();
        let environment = environment_by_name(&self.engine.environments, &environment_name);
        let ram_limit_spec = ram_gib.to_string();
        let disk_quota_spec = disk_gib.to_string();
        let process_limit_text = process_limit.to_string();
        let io_limit_text = io_limit.to_string();
        let swap_limit_text = swap_limit.to_string();

        let plan = match prepare_update_resources(&UpdateResourcesRequest {
            environment_name: &environment_name,
            is_busy: *self.busy(),
            quotas: ResourceQuotasSpec {
                cpu_cores,
                ram_limit_spec: &ram_limit_spec,
                disk_quota_spec: &disk_quota_spec,
                process_limit: &process_limit_text,
                io_limit: &io_limit_text,
                swap_limit: &swap_limit_text,
            },
            has_existing_environment: environment.is_some(),
            used_bytes: environment.as_ref().map_or(0, |item| item.disk_usage_bytes),
            disk_usage_label: environment
                .as_ref()
                .map(|item| item.disk_usage.as_str())
                .unwrap_or(""),
            is_vm: environment
                .as_ref()
                .is_some_and(|item| is_vm_environment_type(&item.env_type)),
        }) {
            Ok(plan) => plan,
            Err(err) => return QString::from(err.to_string().as_str()),
        };

        self.as_mut()
            .run_shell_task(&plan.title, &plan.script, "", &environment_name);
        QString::default()
    }

    pub fn download_os_image(mut self: Pin<&mut Self>, os_id: &QString) {
        let os_id_text = os_id.to_string();
        if os_id_text.is_empty() || *self.busy() || self.demo_mode {
            return;
        }
        let is_task_locked = is_task_lock_active(Path::new(&self.engine.paths.state_dir), false).0;
        let (entry_id, plan) = match prepare_download_os_image(
            &os_id_text,
            &self.engine.config.os_catalog,
            &self.engine.config.os_storage_path,
            is_task_locked,
        ) {
            Ok(result) => result,
            Err(message) => {
                self.as_mut().set_error_message(&message);
                return;
            }
        };
        {
            let mut rust = self.as_mut().rust_mut();
            rust.downloading_os_id = QString::from(entry_id.as_str());
        }
        self.as_mut().rebuild_os_catalog();
        self.as_mut()
            .run_shell_task(&plan.title, &plan.script, "", "");
    }

    pub fn remove_os_image(mut self: Pin<&mut Self>, os_id: &QString) {
        let os_id_text = os_id.to_string();
        if os_id_text.is_empty() || *self.busy() || self.demo_mode {
            return;
        }
        let plan = prepare_remove_os_image(&os_id_text, &self.engine.config.os_storage_path);
        self.as_mut()
            .run_shell_task(&plan.title, &plan.script, "", "");
    }

    /// Starts a non-blocking background pre-fetch for an OS image when selected in the catalog.
    pub fn prefetch_os_image(self: Pin<&mut Self>, os_id: &QString) {
        if self.demo_mode || find_executable("incus").is_none() {
            return;
        }
        let os_id_text = os_id.to_string();
        let is_cached =
            is_os_image_cached_on_disk(&self.engine.config.os_storage_path, &os_id_text);
        let Ok(Some(plan)) = prepare_prefetch_os_image(
            &os_id_text,
            &self.engine.config.os_catalog,
            &self.engine.config.os_storage_path,
            is_cached,
        ) else {
            return;
        };
        let in_flight = std::sync::Arc::clone(&self.prefetch_in_flight);
        if let Ok(mut guard) = in_flight.lock() {
            if !guard.insert(os_id_text.clone()) {
                return;
            }
        }
        std::thread::spawn(move || {
            let _ = std::process::Command::new("/bin/bash")
                .args(["-c", &plan.script])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            if let Ok(mut guard) = in_flight.lock() {
                guard.remove(&os_id_text);
            }
        });
    }

    pub fn copy_ai_command(self: Pin<&mut Self>, name: &QString) {
        let environment_name = name.to_string();
        if environment_name.is_empty() {
            return;
        }
        let environment = environment_by_name(&self.engine.environments, &environment_name);
        let has_secrets = environment
            .as_ref()
            .is_some_and(|item| !item.secret_names.is_empty());
        let workspace_mount_path = environment
            .as_ref()
            .map(|item| item.workspace_mount_path.as_str())
            .filter(|path| !path.is_empty())
            .unwrap_or(CONTAINER_WORKSPACE_PATH);
        let login_user = environment.as_ref().and_then(|item| item.login_user());
        let command = format_ai_exec_command(
            &environment_name,
            has_secrets,
            workspace_mount_path,
            login_user.as_ref(),
        );
        self.copy_text_with_status(&command, &format!("Copied command: {command}"));
    }
}
