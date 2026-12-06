//! Shared harness for the custom Qt `Backend` test binaries.
//!
//! A `Fixture` is a project-mode AIBox root with a stateful fake `incus` (and
//! harmless stubs for the desktop helpers AIBox would otherwise launch) in
//! `PATH`, plus a private secrets store. `BackendHandle` drives any
//! `#[qinvokable]` through the generic C++ shim and reads QObject properties.
//!
//! Both binaries run sequentially, so the process-wide `PATH`, demo flag, and
//! secrets override are restored by `Fixture::drop`.

// Some helpers are only used by one of the two harness binaries.
#![allow(dead_code)]

use std::ffi::CString;
use std::fs;
use std::os::raw::{c_char, c_int, c_void};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

extern "C" {
    pub fn aibox_test_init_gui_app();
    pub fn aibox_test_shutdown_gui_app();
    pub fn aibox_test_process_events(max_ms: c_int);

    pub fn aibox_test_backend_new() -> *mut c_void;
    pub fn aibox_test_backend_free(ptr: *mut c_void);
    pub fn aibox_test_backend_configure(ptr: *mut c_void, path: *const c_char, project_mode: bool);
    pub fn aibox_test_backend_invoke(
        ptr: *mut c_void,
        method: *const c_char,
        args_json: *const c_char,
        buf: *mut c_char,
        buf_len: c_int,
    ) -> c_int;
    pub fn aibox_test_backend_property(
        ptr: *mut c_void,
        name: *const c_char,
        buf: *mut c_char,
        buf_len: c_int,
    ) -> c_int;
    pub fn aibox_test_backend_busy(ptr: *mut c_void) -> bool;
    pub fn aibox_test_backend_env_count(ptr: *mut c_void) -> c_int;
    pub fn aibox_test_backend_environments_json(
        ptr: *mut c_void,
        buf: *mut c_char,
        buf_len: c_int,
    ) -> c_int;
    pub fn aibox_test_backend_selected_env_json(
        ptr: *mut c_void,
        buf: *mut c_char,
        buf_len: c_int,
    ) -> c_int;
}

pub const CALL_TIMEOUT: Duration = Duration::from_secs(20);

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "aibox-harness-{prefix}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).expect("write fake executable");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

/// A project-mode AIBox root with a fake `incus` that answers `list`, `image`,
/// `info`, `storage`, and `export` calls and records every invocation.
///
/// The desktop helpers (`xdg-open`, `xdg-terminal-exec`, `notify-send`,
/// `journalctl`, `sudo`) are stubbed so a test can assert on them without
/// touching the developer's session or waiting on the host journal.
pub struct Fixture {
    pub temp: TempDir,
    pub project: PathBuf,
    pub state: PathBuf,
    pub workspaces: PathBuf,
    pub os_storage: PathBuf,
    pub bin: PathBuf,
    pub stub_log: PathBuf,
    pub secrets_path: PathBuf,
    old_path: Option<String>,
    old_secrets_path: Option<String>,
}

impl Fixture {
    pub fn new(prefix: &str) -> Self {
        let temp = TempDir::new(prefix);
        let project = temp.path().join("proj");
        let state = project.join(".aibox/state");
        let workspaces = project.join(".aibox/workspaces");
        let os_storage = project.join(".aibox/os-images");
        let bin = temp.path().join("bin");
        let stub_log = temp.path().join("incus.log");
        let secrets_path = temp.path().join("host-secrets/secrets.json");
        for dir in [&bin, &state, &workspaces, &os_storage] {
            fs::create_dir_all(dir).expect("create fixture dir");
        }
        fs::create_dir_all(workspaces.join("dev")).expect("create dev workspace");
        fs::create_dir_all(workspaces.join("lab")).expect("create lab workspace");
        fs::create_dir_all(workspaces.join("tpl")).expect("create template workspace");

        fs::write(
            project.join(".aibox/config.json"),
            format!(
                r#"{{"firstRunCompleted":true,"workspaceBase":"{}","osStoragePath":"{}"}}"#,
                workspaces.display(),
                os_storage.display()
            ),
        )
        .expect("write config");

        let list_json = format!(
            r#"[
  {{
    "name": "dev",
    "status": "Stopped",
    "type": "container",
    "profiles": ["default"],
    "config": {{ "limits.cpu": "2", "limits.memory": "4GiB", "user.aibox.record": "true" }},
    "expanded_devices": {{ "workspace": {{ "type": "disk", "source": "{}/dev", "path": "/home/workspace" }} }},
    "snapshots": []
  }},
  {{
    "name": "lab",
    "status": "Running",
    "type": "container",
    "profiles": ["default"],
    "config": {{ "limits.cpu": "4", "limits.memory": "8GiB" }},
    "expanded_devices": {{ "workspace": {{ "type": "disk", "source": "{}/lab", "path": "/home/workspace" }} }},
    "snapshots": []
  }},
  {{
    "name": "tpl",
    "status": "Stopped",
    "type": "container",
    "profiles": ["default"],
    "config": {{ "limits.cpu": "2", "limits.memory": "4GiB", "user.aibox.template": "true" }},
    "expanded_devices": {{ "workspace": {{ "type": "disk", "source": "{}/tpl", "path": "/home/workspace" }} }},
    "snapshots": []
  }}
]"#,
            workspaces.display(),
            workspaces.display(),
            workspaces.display()
        );
        let list_path = temp.path().join("incus-list.json");
        fs::write(&list_path, list_json).expect("write fake incus list");

        // `export` must leave a non-empty archive behind so the export and
        // export-and-wipe verification gates can pass.
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
# A test can make one command block so it has time to be cancelled.
if [ -n "${{AIBOX_TEST_SLOW_PATTERN:-}}" ]; then
    case "$*" in
        *"$AIBOX_TEST_SLOW_PATTERN"*) sleep 5 ;;
    esac
fi
# A test can also force one command to fail so the error branch is covered.
if [ -n "${{AIBOX_TEST_FAIL_PATTERN:-}}" ]; then
    case "$*" in
        *"$AIBOX_TEST_FAIL_PATTERN"*)
            echo "stub incus failure" >&2
            exit 1
            ;;
    esac
fi
if [ "$1" = "list" ]; then
    cat "{list}"
    exit 0
fi
if [ "$1" = "image" ]; then
    echo '[]'
    exit 0
fi
if [ "$1" = "info" ]; then
    echo 'Status: STOPPED'
    exit 0
fi
if [ "$1" = "storage" ] && [ "$2" = "info" ]; then
    echo 'info: {{name: default, driver: dir}}'
    exit 0
fi
if [ "$1" = "export" ] && [ -n "$3" ]; then
    printf 'aibox-fake-archive-bytes' > "$3"
    exit 0
fi
exit 0
"#,
            log = stub_log.display(),
            list = list_path.display()
        );
        write_executable(&bin.join("incus"), &script);

        // Record calls instead of opening the developer's file manager,
        // terminal, or notification daemon.
        for (name, extra) in [
            ("xdg-open", ""),
            ("gio", ""),
            ("xdg-terminal-exec", ""),
            ("notify-send", ""),
            ("sudo", "exit 0\n"),
            ("journalctl", "exit 0\n"),
        ] {
            let log = temp.path().join(format!("{name}.log"));
            let body = format!(
                "#!/bin/sh\nprintf '%s\n' \"$*\" >> \"{}\"\n{extra}",
                log.display()
            );
            write_executable(&bin.join(name), &body);
        }

        let old_path = std::env::var("PATH").ok();
        let new_path = format!("{}:{}", bin.display(), old_path.clone().unwrap_or_default());
        std::env::set_var("PATH", new_path);

        // Never touch the developer's real secrets store.
        let old_secrets_path = std::env::var("AIBOX_SECRETS_PATH").ok();
        std::env::set_var("AIBOX_SECRETS_PATH", &secrets_path);

        Self {
            temp,
            project,
            state,
            workspaces,
            os_storage,
            bin,
            stub_log,
            secrets_path,
            old_path,
            old_secrets_path,
        }
    }

    pub fn stub_log(&self) -> String {
        fs::read_to_string(&self.stub_log).unwrap_or_default()
    }

    /// Waits until the fake `incus` log stops growing.
    ///
    /// A background task blocked in the fake Incus still emits its earlier
    /// commands, so a test that snapshots the call count while the task runs has
    /// to wait for the log to settle first.
    pub fn wait_for_stub_idle(&self) {
        let mut last_len = self.stub_log().len();
        let mut stable_samples = 0;
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let len = self.stub_log().len();
            if len == last_len {
                stable_samples += 1;
                if stable_samples >= 3 {
                    return;
                }
            } else {
                last_len = len;
                stable_samples = 0;
            }
        }
    }

    /// Calls recorded by one of the desktop stubs (`xdg-open`, `sudo`, ...).
    pub fn stub_calls(&self, program: &str) -> String {
        fs::read_to_string(self.temp.path().join(format!("{program}.log"))).unwrap_or_default()
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.os_storage.join("backups")
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.state.join("sessions")
    }

    pub fn task_lock_active(&self, busy: bool) -> bool {
        aibox_core::task::lock::is_task_lock_active(&self.state, busy).0
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        match self.old_path.take() {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }
        match self.old_secrets_path.take() {
            Some(path) => std::env::set_var("AIBOX_SECRETS_PATH", path),
            None => std::env::remove_var("AIBOX_SECRETS_PATH"),
        }
    }
}

pub struct Invoked {
    pub status: i32,
    pub ok: bool,
    pub value: Value,
    pub error: String,
}

pub struct BackendHandle(pub *mut c_void);

impl BackendHandle {
    pub fn new() -> Self {
        let ptr = unsafe { aibox_test_backend_new() };
        assert!(!ptr.is_null(), "Backend allocation failed");
        Self(ptr)
    }

    pub fn configure(&self, path: &Path, project_mode: bool) {
        let c_path = CString::new(path.to_string_lossy().as_ref()).expect("path");
        unsafe { aibox_test_backend_configure(self.0, c_path.as_ptr(), project_mode) };
    }

    pub fn invoke_raw(&self, method: &str, args: &Value) -> Invoked {
        let c_method = CString::new(method).expect("method name");
        let c_args = CString::new(args.to_string()).expect("args json");
        let mut buf = vec![0u8; 65536];
        let status = unsafe {
            aibox_test_backend_invoke(
                self.0,
                c_method.as_ptr(),
                c_args.as_ptr(),
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
            )
        };
        let text = String::from_utf8_lossy(&buf)
            .trim_end_matches('\0')
            .to_string();
        let envelope: Value = serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("invoke {method}: invalid envelope {text:?}: {err}"));
        Invoked {
            status,
            ok: envelope.get("ok").and_then(Value::as_bool).unwrap_or(false),
            value: envelope.get("value").cloned().unwrap_or(Value::Null),
            error: envelope
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }
    }

    /// Asserts the method exists, accepts the arguments, and the call itself
    /// succeeded. Domain-level errors are asserted separately through
    /// `errorMessage` or a returned string.
    pub fn invoke(&self, method: &str, args: Value) -> Value {
        let invoked = self.invoke_raw(method, &args);
        assert_eq!(
            invoked.status, 0,
            "invoke {method} {args} failed: {}",
            invoked.error
        );
        assert!(invoked.ok, "invoke {method} {args} returned an error");
        invoked.value
    }

    pub fn invoke_expect_shim_error(&self, method: &str, args: Value) -> String {
        let invoked = self.invoke_raw(method, &args);
        assert_ne!(
            invoked.status, 0,
            "invoke {method} {args} unexpectedly succeeded"
        );
        assert!(!invoked.error.is_empty(), "missing shim error message");
        invoked.error
    }

    pub fn property(&self, name: &str) -> Value {
        let c_name = CString::new(name).expect("property name");
        let mut buf = vec![0u8; 65536];
        let status = unsafe {
            aibox_test_backend_property(
                self.0,
                c_name.as_ptr(),
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
            )
        };
        let text = String::from_utf8_lossy(&buf)
            .trim_end_matches('\0')
            .to_string();
        let envelope: Value = serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("property {name}: invalid envelope {text:?}: {err}"));
        assert_eq!(status, 0, "property {name} failed: {text}");
        envelope.get("value").cloned().unwrap_or(Value::Null)
    }

    pub fn string_property(&self, name: &str) -> String {
        self.property(name).as_str().unwrap_or_default().to_string()
    }

    pub fn busy(&self) -> bool {
        unsafe { aibox_test_backend_busy(self.0) }
    }

    pub fn env_count(&self) -> i32 {
        unsafe { aibox_test_backend_env_count(self.0) }
    }

    pub fn environments_json(&self) -> Value {
        let mut buf = vec![0u8; 131072];
        let len = unsafe {
            aibox_test_backend_environments_json(
                self.0,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
            )
        };
        serde_json::from_slice(&buf[..len as usize]).expect("environments json")
    }

    pub fn selected_env_json(&self) -> Value {
        let mut buf = vec![0u8; 131072];
        let len = unsafe {
            aibox_test_backend_selected_env_json(
                self.0,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
            )
        };
        serde_json::from_slice(&buf[..len as usize]).expect("selected environment json")
    }

    pub fn wait_for(&self, label: &str, mut predicate: impl FnMut() -> bool) {
        let deadline = Instant::now() + CALL_TIMEOUT;
        while Instant::now() < deadline {
            unsafe { aibox_test_process_events(20) };
            if predicate() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for {label}");
    }

    pub fn wait_for_environments(&self, expected: i32) {
        self.wait_for("environments", || self.env_count() >= expected);
    }

    /// Waits until the detached task and its monitor report completion. The Qt
    /// event loop must run for `qt_thread.queue` callbacks to land.
    pub fn wait_for_idle(&self, fixture: &Fixture) {
        self.wait_for("background task", || {
            !self.busy() && !fixture.task_lock_active(false)
        });
        assert!(
            self.string_property("errorMessage").is_empty(),
            "background task reported an error: {}",
            self.string_property("errorMessage")
        );
    }

    /// Waits until a list/map property has at least `minimum` elements.
    pub fn wait_for_list_len(&self, name: &str, minimum: usize) {
        self.wait_for(name, || {
            self.property(name).as_array().map_or(0, |rows| rows.len()) >= minimum
        });
    }

    pub fn clear_error(&self) {
        self.invoke("clearError", json!([]));
    }
}

impl Drop for BackendHandle {
    fn drop(&mut self) {
        unsafe { aibox_test_backend_free(self.0) };
    }
}

#[allow(clippy::too_many_arguments)]
pub fn create_args(name: &str) -> Value {
    json!([
        name,
        "ubuntu-24.04",
        "full",
        "35GiB",
        "6GiB",
        4,
        "4096",
        "Unlimited",
        "",
        "",
        false,
        "",
        false,
        []
    ])
}

pub fn clone_args(source: &str, new_name: &str) -> Value {
    json!([source, new_name])
}

pub fn find_env<'a>(environments: &'a Value, name: &str) -> &'a Value {
    environments
        .as_array()
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("name").and_then(Value::as_str) == Some(name))
        })
        .unwrap_or_else(|| panic!("environment '{name}' missing from {environments}"))
}
