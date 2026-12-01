use std::path::Path;
use std::pin::Pin;

use cxx_qt::CxxQtType;
use cxx_qt_lib::QString;

use aibox_core::incus::list::environment_by_name;
use aibox_core::secrets::store::environment_secrets_store_path;
use aibox_core::session::sessions_dir_path;
use aibox_core::snapshot::scripts::{
    build_delete_pre_subvol_backup_script, build_set_auto_snapshot_script,
    build_set_workspace_snapshot_script, create_snapshot_script, delete_snapshot_script,
    restore_snapshot_script, wipe_environment_script,
};
use aibox_core::snapshot::workspace::convert_workspace_to_subvolume_script;
use aibox_core::util::names::sanitize_name;
use aibox_core::util::paths::clean_path;
use aibox_core::util::time::{now_compact_stamp, now_epoch_secs};
use aibox_core::workspace::file_access::stop_file_access_process;

use crate::qt_backend::qobject;

impl qobject::Backend {
    pub fn set_environment_auto_snapshot(mut self: Pin<&mut Self>, name: &QString, enabled: bool) {
        let environment_name = name.to_string();
        if environment_name.is_empty() || *self.busy() {
            return;
        }
        let script = build_set_auto_snapshot_script(&environment_name, enabled);
        self.as_mut().run_shell_task(
            &format!("Updating auto-snapshot for '{environment_name}'"),
            &script,
            "",
            &environment_name,
        );
    }

    pub fn set_environment_workspace_snapshot(
        mut self: Pin<&mut Self>,
        name: &QString,
        enabled: bool,
    ) {
        let environment_name = name.to_string();
        if environment_name.is_empty() || *self.busy() {
            return;
        }
        let script = build_set_workspace_snapshot_script(&environment_name, enabled);
        self.as_mut().run_shell_task(
            &format!("Updating workspace snapshots for '{environment_name}'"),
            &script,
            "",
            &environment_name,
        );
    }

    pub fn convert_workspace_to_subvolume(mut self: Pin<&mut Self>, name: &QString) {
        let name_s = name.to_string();
        if name_s.is_empty() || *self.busy() {
            return;
        }
        let Some(env) = environment_by_name(&self.engine.environments, &name_s) else {
            return;
        };
        if env.running {
            self.as_mut().set_error_message(&format!(
                "Stop '{name_s}' before converting its workspace to a Btrfs subvolume."
            ));
            return;
        }
        let ws_path = self.workspace_path_for(&name_s);
        let script = convert_workspace_to_subvolume_script(&name_s, &ws_path);
        self.as_mut().run_shell_task(
            &format!("Converting workspace of '{name_s}' to Btrfs subvolume"),
            &script,
            "",
            &name_s,
        );
    }

    pub fn delete_pre_subvol_backup(mut self: Pin<&mut Self>, name: &QString) {
        let environment_name = name.to_string();
        if environment_name.is_empty() || *self.busy() {
            return;
        }
        let pre_subvol_path = format!(
            "{}.pre-subvol",
            clean_path(&self.workspace_path_for(&environment_name))
        );
        if !Path::new(&pre_subvol_path).exists() {
            return;
        }
        let script = build_delete_pre_subvol_backup_script(&pre_subvol_path);
        self.as_mut().run_shell_task(
            &format!("Removing pre-subvolume backup for '{environment_name}'"),
            &script,
            "",
            &environment_name,
        );
    }

    pub fn create_snapshot(mut self: Pin<&mut Self>, name: &QString, snapshot_name: &QString) {
        let name_s = name.to_string();
        if name_s.is_empty() || *self.busy() {
            return;
        }
        let mut snap = sanitize_name(&snapshot_name.to_string());
        if snap.is_empty() {
            snap = format!("snap-{}", now_compact_stamp());
        }
        if self.demo_mode {
            let snap_for_row = snap.clone();
            self.as_mut()
                .mutate_demo_environment(&name_s, move |object| {
                    let entry = object
                        .entry("snapshots")
                        .or_insert_with(|| serde_json::json!([]));
                    if let Some(snapshots) = entry.as_array_mut() {
                        let exists = snapshots.iter().any(|value| {
                            value.get("name").and_then(|v| v.as_str())
                                == Some(snap_for_row.as_str())
                        });
                        if !exists {
                            snapshots.push(serde_json::json!({"name": snap_for_row}));
                        }
                    }
                });
            self.as_mut().sync_demo_environments();
            self.as_mut()
                .set_status_message(&format!("[Demo] Saved snapshot '{snap}' for '{name_s}'."));
            return;
        }
        let env = environment_by_name(&self.engine.environments, &name_s);
        let ws_path = env
            .map(|e| e.workspace_path.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.workspace_path_for(&name_s));
        let include_ws = env.is_some_and(|e| e.workspace_snapshot_enabled);
        let script = create_snapshot_script(&name_s, &snap, &ws_path, include_ws);
        self.as_mut().run_shell_task(
            &format!("Saving snapshot '{snap}' for '{name_s}'"),
            &script,
            "",
            &name_s,
        );
    }

    pub fn restore_snapshot(
        mut self: Pin<&mut Self>,
        name: &QString,
        snapshot_name: &QString,
        mode: &QString,
    ) {
        let name_s = name.to_string();
        let snap_s = snapshot_name.to_string();
        let mode_s = mode.to_string();
        if name_s.is_empty() || snap_s.is_empty() || *self.busy() {
            return;
        }
        if self.demo_mode {
            self.as_mut().set_status_message(&format!(
                "[Demo] Restored '{name_s}' to snapshot '{snap_s}'."
            ));
            return;
        }
        let env = environment_by_name(&self.engine.environments, &name_s);
        let ws_path = env
            .map(|e| e.workspace_path.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.workspace_path_for(&name_s));
        let has_ws_snap = env.is_some_and(|e| e.workspace_snapshots.iter().any(|s| s == &snap_s));
        if mode_s.trim().eq_ignore_ascii_case("workspace") && !has_ws_snap {
            self.as_mut()
                .set_error_message(&format!("Workspace snapshot '{snap_s}' was not found."));
            return;
        }
        let restore_script = restore_snapshot_script(
            &name_s,
            &snap_s,
            &ws_path,
            &mode_s,
            has_ws_snap,
            now_epoch_secs(),
        );
        let script = if mode_s.trim().eq_ignore_ascii_case("workspace") {
            restore_script
        } else {
            let dbus_stop = self.dbus_stop_script_for_env(&name_s);
            aibox_core::display::combine_scripts(&[dbus_stop, restore_script])
        };
        self.as_mut().run_shell_task(
            &format!("Restoring '{name_s}' to snapshot '{snap_s}'"),
            &script,
            "",
            &name_s,
        );
    }

    pub fn delete_snapshot(mut self: Pin<&mut Self>, name: &QString, snapshot_name: &QString) {
        let name_s = name.to_string();
        let snap_s = snapshot_name.to_string();
        if name_s.is_empty() || snap_s.is_empty() || *self.busy() {
            return;
        }
        if self.demo_mode {
            self.as_mut().mutate_demo_environment(&name_s, |object| {
                for key in ["snapshots", "workspaceSnapshots"] {
                    if let Some(values) = object.get_mut(key).and_then(|value| value.as_array_mut())
                    {
                        values.retain(|value| {
                            value.get("name").and_then(|v| v.as_str()) != Some(snap_s.as_str())
                        });
                    }
                }
            });
            self.as_mut().sync_demo_environments();
            self.as_mut()
                .set_status_message(&format!("[Demo] Deleted snapshot '{snap_s}'."));
            return;
        }
        let env = environment_by_name(&self.engine.environments, &name_s);
        let ws_path = env
            .map(|e| e.workspace_path.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.workspace_path_for(&name_s));
        let has_incus = env.is_some_and(|e| e.snapshots.iter().any(|s| s == &snap_s));
        let has_ws = env.is_some_and(|e| e.workspace_snapshots.iter().any(|s| s == &snap_s));
        let script =
            delete_snapshot_script(&name_s, &snap_s, &ws_path, has_incus || !has_ws, has_ws);
        self.as_mut().run_shell_task(
            &format!("Deleting snapshot '{snap_s}'"),
            &script,
            "",
            &name_s,
        );
    }

    pub fn wipe_environment(
        mut self: Pin<&mut Self>,
        name: &QString,
        delete_workspace_files: bool,
    ) {
        let name_s = name.to_string();
        if name_s.is_empty() || *self.busy() {
            return;
        }
        if self.demo_mode {
            {
                let mut rust = self.as_mut().rust_mut();
                rust.demo_environments
                    .retain(|e| e.get("name").and_then(|v| v.as_str()) != Some(name_s.as_str()));
            }
            self.as_mut().sync_demo_environments();
            self.as_mut().refresh_stale_report();
            self.as_mut()
                .set_status_message(&format!("[Demo] Wiped environment '{name_s}'."));
            return;
        }
        let host_ws = self.workspace_path_for(&name_s);
        let state_dir = self.engine.paths.state_dir.clone();
        let env_sessions_dir = format!(
            "{}/{}",
            sessions_dir_path(&state_dir),
            sanitize_name(&name_s)
        );
        let env_secrets_path =
            environment_secrets_store_path(&self.engine.secrets.secrets_path, &name_s);
        stop_file_access_process(&state_dir, &name_s);
        let dbus_stop = self.dbus_stop_script_for_env(&name_s);
        let wipe_script = wipe_environment_script(
            &name_s,
            &host_ws,
            delete_workspace_files,
            &env_sessions_dir,
            &env_secrets_path,
        );
        let script = aibox_core::display::combine_scripts(&[dbus_stop, wipe_script]);
        self.as_mut().run_shell_task(
            &format!("Wiping environment '{name_s}'"),
            &script,
            "",
            &name_s,
        );
    }
}
