//! Workspace runtime security tests: root file access state, clipboard image
//! paste, extra host mounts, and per-file diffs.
//!
//! Every scenario builds a real directory tree in a unique [`TempDir`] and, for
//! the generated shell scripts, runs them through `/bin/bash` with a fake
//! `incus` on `PATH`. No network, real Incus, btrfs, or desktop session is used.

mod common;

use std::collections::HashSet;
use std::ffi::CString;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use common::{nul_separated_argv, set_mtime, TempDir};

use aibox_core::snapshot::workspace::workspace_snapshot_dir;
use aibox_core::workspace::diff::{
    cap_diff_lines, has_intermediate_symlink_escape, is_likely_binary_data, is_safe_relative_path,
    prepare_file_diff, restore_single_file, shape_file_diff_output, FileDiffPrep,
    DEFAULT_MAX_DIFF_LINES,
};
use aibox_core::workspace::file_access::{
    apply_file_access_state, build_file_access_mount_script, choose_file_access_port,
    collect_reserved_file_access_ports, file_access_dir_path, file_access_log_path,
    file_access_process_alive, file_access_state_path, kill_file_access_if_alive,
    load_file_access_state, read_file_access_failure_detail, stop_file_access_process,
    validate_enable_file_access, write_file_access_state, FileAccessEnvInput, FileAccessEnvOutput,
    MAX_FAILURE_DETAIL_CHARS,
};
use aibox_core::workspace::mounts::{
    add_extra_mount_script, extra_mount_device_name, prepare_add_extra_mount,
    remove_extra_mount_script, validate_extra_mount_path, AddExtraMountRequest,
};
use aibox_core::workspace::paste::{
    paste_dir_path, pasted_image_container_path, prepare_pasted_image_path,
    prune_stale_pasted_images,
};
use aibox_core::workspace::readme::{
    paste_workspace_readme_image, read_workspace_readme, save_workspace_readme,
    MAX_WORKSPACE_README_BYTES, MAX_WORKSPACE_README_IMAGE_BYTES, WORKSPACE_README_DIR,
    WORKSPACE_README_FILE,
};

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn days_ago(days: u64) -> SystemTime {
    SystemTime::now() - Duration::from_secs(days * 86_400)
}

fn write_state(state_dir: &str, name: &str, pid: i64, port: i32) {
    write_file_access_state(state_dir, name, pid, port, "2026-11-29T00:00:00Z")
        .expect("write file access state");
}

/// Runs `script` with a fake `incus` first on `PATH` and returns the argv the
/// fake received. Proves quoting survives real shell parsing.
fn run_with_fake_incus(dir: &Path, script: &str) -> Vec<String> {
    let bin_dir = dir.join("fake-bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let argv_path = dir.join("argv.bin");
    let _ = fs::remove_file(&argv_path);
    let fake = bin_dir.join("incus");
    let fake_script = format!(
        "#!/bin/sh\nfor arg in \"$@\"; do printf '%s\\0' \"$arg\"; done > '{}'\n",
        text(&argv_path)
    );
    fs::write(&fake, fake_script).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();

    let output = Command::new("/bin/bash")
        .arg("-c")
        .arg(script)
        .env("PATH", format!("{}:/usr/bin:/bin", text(&bin_dir)))
        .current_dir(dir)
        .output()
        .expect("run script");
    assert!(
        output.status.success(),
        "script failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        script
    );

    nul_separated_argv(&fs::read(&argv_path).unwrap_or_default())
}

// ---------------------------------------------------------------------------
// Root file access
// ---------------------------------------------------------------------------

#[test]
fn file_access_state_paths_are_sanitized_and_corruption_is_ignored() {
    let dir = TempDir::new("fa-state");
    let state = text(dir.path());

    for hostile in ["../../etc/passwd", "/root/../root", "..", ""] {
        let state_path = file_access_state_path(&state, hostile);
        let log_path = file_access_log_path(&state, hostile);
        assert!(
            state_path.starts_with(&format!("{state}/file-access/")),
            "state path escaped: {state_path}"
        );
        assert!(
            log_path.starts_with(&format!("{state}/file-access/")),
            "log path escaped: {log_path}"
        );
        assert!(
            !state_path.contains(".."),
            "state path has ..: {state_path}"
        );
    }

    assert!(load_file_access_state(&state, "alpha").is_none());

    fs::create_dir_all(file_access_dir_path(&state)).unwrap();
    let alpha_state = file_access_state_path(&state, "alpha");
    for corrupt in ["{not json", "[1, 2, 3]", "\"text\"", "null"] {
        fs::write(&alpha_state, corrupt).unwrap();
        assert!(
            load_file_access_state(&state, "alpha").is_none(),
            "corrupt state accepted: {corrupt}"
        );
    }

    // A state file written by an older build without `startedAt` still loads.
    fs::write(&alpha_state, r#"{"name":"alpha","pid":1234,"port":2233}"#).unwrap();
    let loaded = load_file_access_state(&state, "alpha").unwrap();
    assert_eq!(loaded.name, "alpha");
    assert_eq!(loaded.pid, 1234);
    assert_eq!(loaded.port, 2233);
    assert_eq!(loaded.started_at, "");

    write_state(&state, "beta", 4321, 2222);
    let beta = load_file_access_state(&state, "beta").unwrap();
    assert_eq!(
        beta,
        aibox_core::workspace::file_access::FileAccessState {
            name: "beta".to_string(),
            pid: 4321,
            port: 2222,
            started_at: "2026-11-29T00:00:00Z".to_string(),
        }
    );
}

#[test]
fn file_access_process_guard_requires_the_listener_command_line() {
    let own_pid = std::process::id() as i64;
    assert!(!file_access_process_alive(0, "dev"));
    assert!(!file_access_process_alive(-1, "dev"));
    assert!(!file_access_process_alive(own_pid, ""));

    // A live PID that is not `incus file mount <name>` is not trusted, and the
    // kill helper must leave it alone.
    assert!(!file_access_process_alive(
        own_pid,
        "session-22-not-a-listener"
    ));
    kill_file_access_if_alive(own_pid, "session-22-not-a-listener", 9);
    assert_eq!(std::process::id() as i64, own_pid);
}

#[test]
fn file_access_ports_avoid_every_other_state_file() {
    let dir = TempDir::new("fa-ports");
    let state = text(dir.path());
    write_state(&state, "alpha", 1, 2230);
    write_state(&state, "beta", 1, 2231);
    fs::write(file_access_state_path(&state, "broken"), "not json").unwrap();
    fs::write(file_access_state_path(&state, "not-a-state"), "").unwrap();
    fs::create_dir_all(PathBuf::from(file_access_dir_path(&state)).join("dir.json")).unwrap();

    let mut reserved: HashSet<i32> = collect_reserved_file_access_ports(&state)
        .into_iter()
        .collect();
    assert_eq!(reserved, HashSet::from([2230, 2231]));

    let chosen = choose_file_access_port(&reserved, Some(|port| port != 2232), 2230, 2240);
    assert_eq!(chosen, 2233);
    assert!(!reserved.contains(&chosen));
    reserved.insert(chosen);
    assert_eq!(
        choose_file_access_port(&reserved, Some(|port| port != 2232), 2230, 2240),
        2234
    );

    let all_reserved: HashSet<i32> = (2230..=2240).collect();
    assert_eq!(
        choose_file_access_port::<fn(i32) -> bool>(&all_reserved, None, 2230, 2240),
        0
    );
    assert_eq!(
        choose_file_access_port::<fn(i32) -> bool>(&HashSet::new(), None, 10, 5),
        0
    );
    assert!(collect_reserved_file_access_ports(&text(&dir.path().join("missing"))).is_empty());
}

#[test]
fn apply_file_access_state_drops_dead_and_missing_environments() {
    let dir = TempDir::new("fa-apply");
    let state = text(dir.path());

    let empty = apply_file_access_state(
        &state,
        &[FileAccessEnvInput {
            name: "alpha".to_string(),
            running: true,
        }],
    );
    assert_eq!(
        empty.envs,
        vec![FileAccessEnvOutput {
            active: false,
            port: 0,
            url: String::new(),
        }]
    );
    assert!(empty.pending_kills.is_empty());

    // PID 1 is alive but is not our listener, so every stale state is dropped
    // without signalling anything.
    write_state(&state, "alpha", 1, 2233);
    fs::write(file_access_log_path(&state, "alpha"), "listener died\n").unwrap();
    write_state(&state, "ghost", 1, 2234);
    fs::write(file_access_log_path(&state, "ghost"), "ghost\n").unwrap();

    let result = apply_file_access_state(
        &state,
        &[
            FileAccessEnvInput {
                name: "alpha".to_string(),
                running: true,
            },
            FileAccessEnvInput {
                name: String::new(),
                running: true,
            },
            FileAccessEnvInput {
                name: "../alpha".to_string(),
                running: true,
            },
        ],
    );
    assert_eq!(result.envs.len(), 3);
    for env in &result.envs {
        assert!(!env.active);
        assert_eq!(env.port, 0);
        assert!(env.url.is_empty());
    }
    assert!(result.pending_kills.is_empty());
    assert!(!Path::new(&file_access_state_path(&state, "alpha")).exists());
    assert!(!Path::new(&file_access_log_path(&state, "alpha")).exists());
    assert!(!Path::new(&file_access_state_path(&state, "ghost")).exists());

    assert_eq!(stop_file_access_process(&state, "alpha"), None);
    assert_eq!(stop_file_access_process(&state, ""), None);
}

#[test]
fn file_access_state_pointing_at_another_live_process_is_never_trusted() {
    let dir = TempDir::new("fa-other-pid");
    let state = text(dir.path());
    let own_pid = std::process::id() as i64;

    // The state claims our PID, but no test runner is an `incus file mount`
    // listener, so the guard must refuse to signal or keep it active.
    write_state(&state, "alpha", own_pid, 2233);
    assert!(!file_access_process_alive(own_pid, "alpha"));
    let result = apply_file_access_state(
        &state,
        &[FileAccessEnvInput {
            name: "alpha".to_string(),
            running: true,
        }],
    );
    assert!(!result.envs[0].active);
    assert_eq!(result.envs[0].port, 0);
    assert!(result.pending_kills.is_empty());
    kill_file_access_if_alive(own_pid, "alpha", 9);
    assert_eq!(
        std::process::id() as i64,
        own_pid,
        "a foreign PID was signalled"
    );
}

#[test]
fn file_access_validation_rejects_every_blocked_precondition() {
    assert!(validate_enable_file_access("", false, true, false, true).is_err());
    assert!(validate_enable_file_access("box", true, true, false, true).is_err());
    assert!(validate_enable_file_access("box", false, false, false, true).is_err());
    assert!(validate_enable_file_access("tpl", false, true, true, true).is_err());
    assert!(validate_enable_file_access("box", false, true, false, false).is_err());
    assert!(validate_enable_file_access("box", false, true, false, true).is_ok());

    let missing = validate_enable_file_access("missing-box", false, false, false, false)
        .expect_err("missing environment must fail");
    assert!(missing.contains("missing-box"));
    let template = validate_enable_file_access("tpl", false, true, true, true)
        .expect_err("template must fail");
    assert!(template.to_lowercase().contains("template"));
}

#[test]
fn file_access_mount_script_quotes_hostile_names_and_paths() {
    let dir = TempDir::new("fa-script");
    let sentinel = dir.path().join("pwned");
    let log = dir
        .path()
        .join("listener log 'with' spaces; touch pwned.log");
    fs::write(&log, "cannot bind\n").unwrap();

    for hostile_name in [
        "Evil'; touch pwned; #",
        "a b\nc",
        "$(touch pwned)",
        "`touch pwned`",
        "double \"quote\" and \\ backslash",
    ] {
        let script = build_file_access_mount_script(hostile_name, 2222, &text(&log));
        assert!(
            Command::new("/bin/bash")
                .arg("-n")
                .arg("-c")
                .arg(&script)
                .status()
                .unwrap()
                .success(),
            "bash -n rejected mount script: {script}"
        );

        let argv = run_with_fake_incus(dir.path(), &script);
        assert_eq!(
            argv,
            vec![
                "file".to_string(),
                "mount".to_string(),
                hostile_name.to_string(),
                "--listen".to_string(),
                "127.0.0.1:2222".to_string(),
                "--no-auth".to_string(),
            ],
            "quoting changed argv for {hostile_name:?}"
        );
        assert!(!sentinel.exists(), "shell injection executed via name");
        // The script redirects the listener output into the log, so it is
        // truncated on start instead of appended to.
        assert_eq!(fs::read_to_string(&log).unwrap(), "");
    }
}

#[test]
fn file_access_failure_detail_is_bounded_and_never_leaks_past_the_cap() {
    let dir = TempDir::new("fa-detail");
    assert_eq!(read_file_access_failure_detail(""), "");
    assert_eq!(
        read_file_access_failure_detail(&text(&dir.path().join("missing.log"))),
        ""
    );

    let log = dir.path().join("fa.log");
    fs::write(&log, "starting\n\n  Error: address already in use  \r\n\n").unwrap();
    assert_eq!(
        read_file_access_failure_detail(&text(&log)),
        "Error: address already in use"
    );

    // A huge single line must be capped and nothing beyond the cap may survive.
    let marker = "TAIL_MARKER_BEYOND_LIMIT";
    let long = format!("{}{}", "x".repeat(64 * 1024), marker);
    fs::write(&log, &long).unwrap();
    let detail = read_file_access_failure_detail(&text(&log));
    assert!(detail.ends_with("..."), "capped detail: {detail}");
    assert!(detail.len() <= MAX_FAILURE_DETAIL_CHARS + 3);
    assert!(!detail.contains(marker));

    // Only the tail is read, so an old first line cannot be reported.
    let head_marker = "HEAD_MARKER_LONG_GONE";
    let mut content = format!("{head_marker}\n");
    content.push_str(&"y".repeat(128 * 1024));
    content.push_str("\nfinal failure line\n");
    fs::write(&log, &content).unwrap();
    let detail = read_file_access_failure_detail(&text(&log));
    assert_eq!(detail, "final failure line");
    assert!(!detail.contains(head_marker));

    // Non-UTF-8 output degrades to a lossy string instead of nothing.
    fs::write(&log, b"listener: \xff\xfe failed to bind\n").unwrap();
    let detail = read_file_access_failure_detail(&text(&log));
    assert!(detail.contains("failed to bind"), "detail: {detail}");
}

// ---------------------------------------------------------------------------
// Clipboard image paste
// ---------------------------------------------------------------------------

#[test]
fn paste_paths_stay_inside_the_workspace_paste_dir() {
    let dir = TempDir::new("paste-paths");
    let ws = dir.path().join("ws");
    fs::create_dir_all(&ws).unwrap();

    assert_eq!(paste_dir_path(&text(&ws)), text(&ws.join(".aibox-paste")));

    let first = prepare_pasted_image_path(&text(&ws)).unwrap();
    assert_eq!(Path::new(&first).parent().unwrap(), ws.join(".aibox-paste"));
    fs::write(&first, b"png1").unwrap();
    let second = prepare_pasted_image_path(&text(&ws)).unwrap();
    assert_ne!(first, second);
    assert!(Path::new(&second).starts_with(ws.join(".aibox-paste")));
    fs::write(&second, b"png2").unwrap();

    // The container path uses only the file name, never host components.
    for host_path in [
        first.as_str(),
        "/etc/passwd",
        "/../../etc/shadow",
        "relative/../x.png",
        "..",
        "/",
    ] {
        let container = pasted_image_container_path("/home/workspace/", host_path);
        assert!(
            container.starts_with("/home/workspace/.aibox-paste/"),
            "escaped container path: {container} for {host_path:?}"
        );
        assert!(!container.contains(".."));
        assert!(!container.contains("//"));
        assert!(!container["/home/workspace/.aibox-paste/".len()..].contains('/'));
    }

    // A trailing slash in the container workspace is normalized, not doubled.
    assert_eq!(
        pasted_image_container_path("/home/workspace///", "/tmp/paste-1.png"),
        "/home/workspace/.aibox-paste/paste-1.png"
    );
}

#[test]
fn paste_folder_symlink_cannot_redirect_writes_or_pruning() {
    let dir = TempDir::new("paste-link");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let outside_png = outside.join("paste-19700101-000000.png");
    fs::write(&outside_png, b"host data").unwrap();
    set_mtime(&outside_png, days_ago(90));

    let ws = dir.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    symlink(&outside, ws.join(".aibox-paste")).unwrap();

    let err =
        prepare_pasted_image_path(&text(&ws)).expect_err("symlinked paste dir must be refused");
    assert!(err.contains("symbolic link"), "unexpected error: {err}");

    prune_stale_pasted_images(&text(&ws), 7);
    assert_eq!(fs::read(&outside_png).unwrap(), b"host data");
    assert!(outside_png.exists());

    // A plain file in place of the folder is refused too.
    let other_ws = dir.path().join("ws-file");
    fs::create_dir_all(&other_ws).unwrap();
    fs::write(other_ws.join(".aibox-paste"), b"not a directory").unwrap();
    assert!(prepare_pasted_image_path(&text(&other_ws)).is_err());
    prune_stale_pasted_images(&text(&other_ws), 7);
    assert_eq!(
        fs::read(other_ws.join(".aibox-paste")).unwrap(),
        b"not a directory"
    );
}

#[test]
fn paste_pruning_only_removes_old_regular_files_inside_the_paste_dir() {
    let dir = TempDir::new("paste-prune");
    let ws = dir.path().join("ws");
    let paste = ws.join(".aibox-paste");
    fs::create_dir_all(&paste).unwrap();

    let old_png = paste.join("paste-old.png");
    let fresh_png = paste.join("paste-fresh.png");
    let old_txt = paste.join("keep-old.txt");
    let nested = paste.join("nested");
    fs::write(&old_png, b"old").unwrap();
    fs::write(&fresh_png, b"fresh").unwrap();
    fs::write(&old_txt, b"old notes").unwrap();
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("paste-old.png"), b"nested").unwrap();

    let outside = dir.path().join("outside.txt");
    fs::write(&outside, b"do-not-delete").unwrap();
    let link = paste.join("paste-link.png");
    symlink(&outside, &link).unwrap();

    set_mtime(&old_png, days_ago(30));
    set_mtime(&old_txt, days_ago(30));
    set_mtime(&nested.join("paste-old.png"), days_ago(30));
    set_mtime(&outside, days_ago(30));

    prune_stale_pasted_images(&text(&ws), 7);

    assert!(!old_png.exists());
    assert!(fresh_png.exists());
    assert!(old_txt.exists(), "non-paste files must never be pruned");
    assert!(
        nested.join("paste-old.png").exists(),
        "nested files are outside the paste directory listing"
    );
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(&outside).unwrap(), b"do-not-delete");
}

// ---------------------------------------------------------------------------
// Extra host mounts
// ---------------------------------------------------------------------------

#[test]
fn extra_mount_validation_rejects_relative_traversal_and_special_paths() {
    let dir = TempDir::new("mounts-validate");
    let safe = dir.path().join("data");
    let other = dir.path().join("other");
    fs::create_dir_all(&safe).unwrap();
    fs::create_dir_all(&other).unwrap();
    let plain_file = dir.path().join("a-file.txt");
    fs::write(&plain_file, b"file").unwrap();
    let socket = dir.path().join("a.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    let fifo = dir.path().join("a.fifo");
    let c_fifo = CString::new(text(&fifo)).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
    let ssh_dir = dir.path().join("home/.ssh/keys");
    fs::create_dir_all(&ssh_dir).unwrap();
    let config_dir = dir.path().join("cfg");
    fs::create_dir_all(config_dir.join("nested")).unwrap();

    for relative in ["", "   ", ".", "..", "data", "./data", "../"] {
        assert!(
            validate_extra_mount_path(relative, &[]).is_err(),
            "relative path accepted: {relative:?}"
        );
    }

    for blocked in [
        text(&plain_file),
        text(&socket),
        text(&fifo),
        "/dev/null".to_string(),
        "/dev".to_string(),
        "/".to_string(),
        "/etc".to_string(),
        "/proc".to_string(),
        text(&ssh_dir),
        text(&safe.join("missing")),
    ] {
        assert!(
            validate_extra_mount_path(&blocked, &[]).is_err(),
            "path accepted: {blocked}"
        );
    }

    assert!(validate_extra_mount_path(&text(&safe), &[text(&config_dir)]).is_ok());
    assert!(validate_extra_mount_path(&text(&other), &[text(&config_dir)]).is_ok());
    for forbidden in [text(&config_dir), text(&config_dir.join("nested"))] {
        assert!(
            validate_extra_mount_path(&forbidden, &[text(&config_dir)]).is_err(),
            "forbidden config path accepted: {forbidden}"
        );
    }

    // A symlink is resolved before the checks, so links cannot smuggle a
    // blocked system directory past them.
    let link_to_etc = dir.path().join("link-etc");
    symlink("/etc", &link_to_etc).unwrap();
    assert!(validate_extra_mount_path(&text(&link_to_etc), &[]).is_err());
    let link_to_safe = dir.path().join("link-safe");
    symlink(&safe, &link_to_safe).unwrap();
    assert!(validate_extra_mount_path(&text(&link_to_safe), &[]).is_ok());
}

#[test]
fn extra_mount_preparation_reuses_the_checked_path_and_unique_device_names() {
    let dir = TempDir::new("mounts-prepare");
    let data = dir.path().join("data");
    let other = dir.path().join("other");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&other).unwrap();

    fn request<'a>(
        host: &'a str,
        mount_name: &'a str,
        is_read_only: bool,
        existing: &'a [(String, String)],
    ) -> AddExtraMountRequest<'a> {
        AddExtraMountRequest {
            environment_name: "ct1",
            is_busy: false,
            host_path: host,
            mount_name,
            is_read_only,
            has_confirmed_read_write: true,
            forbidden_config_paths: &[],
            has_existing_environment: true,
            existing_mounts: existing,
            container_workspace_path: "/home/workspace",
        }
    }

    let prepared = prepare_add_extra_mount(&request(&text(&data), "data", true, &[]))
        .expect("safe mount must prepare");
    assert_eq!(prepared.device_name, "mnt-data");
    assert_eq!(prepared.container_path, "/home/workspace/data");
    assert_eq!(
        prepared.resolved_source,
        text(&fs::canonicalize(&data).unwrap())
    );
    assert!(prepared.script.contains("readonly=true shift=true"));

    // Mount name omitted: the host directory name is sanitized for the device.
    let derived = prepare_add_extra_mount(&request(&text(&data), "", true, &[])).unwrap();
    assert_eq!(derived.device_name, "mnt-data");

    // Two names that sanitize to the same device cannot both be added.
    let duplicate_device = vec![("mnt-data".to_string(), "/home/workspace/other".to_string())];
    assert!(
        prepare_add_extra_mount(&request(&text(&other), "Data!", true, &duplicate_device)).is_err()
    );
    let duplicate_path = vec![("mnt-other".to_string(), "/home/workspace/data".to_string())];
    assert!(
        prepare_add_extra_mount(&request(&text(&other), "other", true, &duplicate_path)).is_err()
    );

    for reserved in ["workspace", "root", "x11", "Workspace", "ROOT"] {
        assert!(
            prepare_add_extra_mount(&request(&text(&data), reserved, true, &[])).is_err(),
            "reserved mount name accepted: {reserved}"
        );
    }

    let hostile =
        prepare_add_extra_mount(&request(&text(&data), "My Data; rm -rf / #", true, &[])).unwrap();
    assert_eq!(hostile.device_name, "mnt-my-data-rm-rf");
    assert!(Command::new("/bin/bash")
        .arg("-n")
        .arg("-c")
        .arg(&hostile.script)
        .status()
        .unwrap()
        .success());

    let data_path = text(&data);
    let mut busy = request(&data_path, "data", true, &[]);
    busy.is_busy = true;
    assert!(prepare_add_extra_mount(&busy).is_err());

    let mut unconfirmed = request(&data_path, "data", false, &[]);
    unconfirmed.has_confirmed_read_write = false;
    assert!(prepare_add_extra_mount(&unconfirmed).is_err());

    let mut missing = request(&data_path, "data", true, &[]);
    missing.has_existing_environment = false;
    assert!(prepare_add_extra_mount(&missing).is_err());

    let mut unnamed = request(&data_path, "data", true, &[]);
    unnamed.environment_name = "";
    assert!(prepare_add_extra_mount(&unnamed).is_err());
}

#[test]
fn extra_mount_scripts_quote_every_argument() {
    let dir = TempDir::new("mounts-script");
    let sentinel = dir.path().join("pwned");
    let hostile_host = "/tmp/host dir '; touch pwned; #";
    let hostile_container = "/home/workspace/evil'; touch pwned; #";
    let script = add_extra_mount_script(
        "ct'; touch pwned; #",
        "mnt-data",
        hostile_host,
        hostile_container,
        false,
    );
    assert!(Command::new("/bin/bash")
        .arg("-n")
        .arg("-c")
        .arg(&script)
        .status()
        .unwrap()
        .success());
    let argv = run_with_fake_incus(dir.path(), &script);
    assert_eq!(
        argv,
        vec![
            "config".to_string(),
            "device".to_string(),
            "add".to_string(),
            "ct'; touch pwned; #".to_string(),
            "mnt-data".to_string(),
            "disk".to_string(),
            format!("source={hostile_host}"),
            format!("path={hostile_container}"),
            "readonly=false".to_string(),
            "shift=true".to_string(),
        ]
    );
    assert!(!sentinel.exists());

    let remove = remove_extra_mount_script("ct'; touch pwned; #", "mnt-'x'");
    assert!(Command::new("/bin/bash")
        .arg("-n")
        .arg("-c")
        .arg(&remove)
        .status()
        .unwrap()
        .success());
    let argv = run_with_fake_incus(dir.path(), &remove);
    assert_eq!(
        argv,
        vec![
            "config".to_string(),
            "device".to_string(),
            "remove".to_string(),
            "ct'; touch pwned; #".to_string(),
            "mnt-'x'".to_string(),
        ]
    );
    assert!(!sentinel.exists());
    assert_eq!(extra_mount_device_name("@@@"), "");
    assert_eq!(extra_mount_device_name("My Data"), "mnt-my-data");
}

// ---------------------------------------------------------------------------
// Per-file diffs
// ---------------------------------------------------------------------------

#[test]
fn diff_parent_symlinks_are_rejected_with_real_directories() {
    let dir = TempDir::new("diff-link");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), b"host secret\n").unwrap();

    let ws = dir.path().join("workspaces/box1");
    fs::create_dir_all(ws.join("sub")).unwrap();
    fs::write(ws.join("sub/ok.txt"), b"current\n").unwrap();
    fs::write(ws.join("top.txt"), b"top\n").unwrap();
    symlink(&outside, ws.join("link")).unwrap();
    symlink(ws.join("sub"), ws.join("inner")).unwrap();

    assert!(has_intermediate_symlink_escape(&ws, "link/secret.txt"));
    assert!(has_intermediate_symlink_escape(&ws, "inner/ok.txt"));
    assert!(!has_intermediate_symlink_escape(&ws, "sub/ok.txt"));
    assert!(!has_intermediate_symlink_escape(&ws, "top.txt"));
    // A final-component symlink is handled by `prepare_file_diff`, not here.
    assert!(!has_intermediate_symlink_escape(&ws, "link"));
    assert!(!has_intermediate_symlink_escape(&ws, "missing/secret.txt"));
    assert!(!has_intermediate_symlink_escape(
        &dir.path().join("missing-root"),
        "a/b"
    ));

    let snap_root = PathBuf::from(workspace_snapshot_dir(&text(&ws), "box1")).join("s1");
    fs::create_dir_all(snap_root.join("sub")).unwrap();
    fs::write(snap_root.join("sub/ok.txt"), b"snapshot\n").unwrap();
    symlink(&outside, snap_root.join("link")).unwrap();

    let ws_str = text(&ws);
    for (relative, rejects) in [
        ("link/secret.txt", true),
        ("inner/ok.txt", true),
        ("sub/ok.txt", false),
        ("top.txt", false),
    ] {
        match prepare_file_diff("box1", "s1", &ws_str, relative, "modified") {
            FileDiffPrep::Immediate { info, .. } => {
                assert!(rejects, "unexpected rejection for {relative}: {info}");
                assert!(info.contains("symlink escape"), "unexpected info: {info}");
            }
            FileDiffPrep::RunDiff { args } => {
                assert!(!rejects, "expected rejection for {relative}");
                assert_eq!(args[5], format!("{}/{relative}", text(&snap_root)));
                assert_eq!(args[6], format!("{ws_str}/{relative}"));
            }
        }
    }

    // Added/deleted statuses skip the missing side but still reject escapes on
    // the side that exists.
    for (relative, status) in [("link/secret.txt", "added"), ("link/secret.txt", "deleted")] {
        match prepare_file_diff("box1", "s1", &ws_str, relative, status) {
            FileDiffPrep::Immediate { info, .. } => assert!(info.contains("symlink escape")),
            other => panic!("expected symlink rejection for {status}, got {other:?}"),
        }
    }

    // Missing snapshot side becomes /dev/null for an added file.
    match prepare_file_diff("box1", "s1", &ws_str, "top.txt", "added") {
        FileDiffPrep::RunDiff { args } => {
            assert_eq!(args[5], "/dev/null");
            assert_eq!(args[6], format!("{ws_str}/top.txt"));
        }
        other => panic!("expected RunDiff, got {other:?}"),
    }

    // A final symlink is shown as a target, never followed.
    symlink("/etc/passwd", ws.join("top-link")).unwrap();
    match prepare_file_diff("box1", "s1", &ws_str, "top-link", "added") {
        FileDiffPrep::Immediate { text, info } => {
            assert_eq!(info, "top-link");
            assert!(text.contains("/etc/passwd"));
        }
        other => panic!("expected symlink target preview, got {other:?}"),
    }
}

#[test]
fn diff_relative_path_filter_rejects_traversal_and_nul_bytes() {
    let hostile = [
        "",
        "/",
        "///",
        "/etc/passwd",
        ".",
        "..",
        "./a",
        "../a",
        "a/.",
        "a/..",
        "a/./b",
        "a/../b",
        "a\0b",
        "a/b\0",
        "\0",
        "a//../b",
        "a/../../b",
    ];
    for path in hostile {
        assert!(!is_safe_relative_path(path), "expected rejected: {path:?}");
    }
    let safe = [
        "a",
        "a/b.txt",
        ".../file",
        "a..b/c.d",
        ".hidden/file",
        "dir/",
    ];
    for path in safe {
        assert!(is_safe_relative_path(path), "expected safe: {path:?}");
    }
}

#[test]
fn diff_capping_and_exit_shaping_are_exact() {
    assert_eq!(cap_diff_lines("", 1), (String::new(), false));
    assert_eq!(cap_diff_lines("a\nb\nc", 3), ("a\nb\nc".to_string(), false));
    assert_eq!(cap_diff_lines("a\nb\nc", 2), ("a\nb".to_string(), true));
    assert_eq!(cap_diff_lines("a\nb", 0), ("a".to_string(), true));
    assert_eq!(cap_diff_lines("a\nb", -5), ("a".to_string(), true));

    let exact: Vec<String> = (0..2000).map(|i| format!("+line {i}")).collect();
    let exact = exact.join("\n");
    let (capped, truncated) = cap_diff_lines(&exact, DEFAULT_MAX_DIFF_LINES);
    assert!(!truncated);
    assert_eq!(capped, exact);

    let over: Vec<String> = (0..2001).map(|i| format!("+line {i}")).collect();
    let over = over.join("\n");
    let (capped, truncated) = cap_diff_lines(&over, DEFAULT_MAX_DIFF_LINES);
    assert!(truncated);
    assert_eq!(capped.split('\n').count(), 2000);
    assert!(!capped.contains("+line 2000"));

    assert_eq!(
        shape_file_diff_output(1, "diff body", "a b.txt"),
        aibox_core::workspace::diff::FileDiffOutput {
            text: "diff body".to_string(),
            info: "a b.txt".to_string(),
        }
    );
    assert_eq!(shape_file_diff_output(0, "", "empty.txt").info, "empty.txt");
    for code in [-1, 2, 128] {
        let shaped = shape_file_diff_output(code, "ignored", "src/main.rs");
        assert!(shaped.text.is_empty());
        assert_eq!(shaped.info, "Could not generate diff for src/main.rs.");
    }
    let big: Vec<String> = (0..DEFAULT_MAX_DIFF_LINES + 1)
        .map(|i| format!("+row {i}"))
        .collect();
    let shaped = shape_file_diff_output(1, &big.join("\n"), "big.txt");
    assert!(shaped.info.contains("diff capped at 2000 lines"));
    assert_eq!(shaped.text.split('\n').count(), 2000);

    // The binary heuristic only looks at the first sample window.
    assert!(!is_likely_binary_data(&vec![b'a'; 9000]));
    let mut late_nul = vec![b'a'; 9000];
    late_nul.push(0);
    assert!(!is_likely_binary_data(&late_nul));
    assert!(is_likely_binary_data(b"PK\x03\x04\x00"));
}

#[test]
fn workspace_readme_stays_inside_its_bundle_and_refuses_symlinks() {
    let dir = TempDir::new("readme");
    let ws = dir.path().join("workspaces/box1");
    fs::create_dir_all(&ws).unwrap();
    let ws_path = text(&ws);

    assert_eq!(read_workspace_readme(&ws_path, false).unwrap(), "");
    assert!(ws.join(WORKSPACE_README_DIR).is_dir());
    save_workspace_readme(&ws_path, false, "# Project\n\nNotes.\n").unwrap();
    assert_eq!(
        read_workspace_readme(&ws_path, false).unwrap(),
        "# Project\n\nNotes.\n"
    );
    let readme = ws.join(WORKSPACE_README_DIR).join(WORKSPACE_README_FILE);
    assert_eq!(
        fs::read_to_string(&readme).unwrap(),
        "# Project\n\nNotes.\n"
    );

    // Home-layout environments keep the bundle beside `home/` and `root/`.
    let environment = dir.path().join("workspaces/box2");
    let home = environment.join("home");
    fs::create_dir_all(&home).unwrap();
    save_workspace_readme(&text(&home), true, "# Beside home\n").unwrap();
    assert_eq!(
        fs::read_to_string(environment.join("README/README.md")).unwrap(),
        "# Beside home\n"
    );
    assert!(!home.join(WORKSPACE_README_DIR).exists());

    let oversized = "a".repeat(MAX_WORKSPACE_README_BYTES as usize + 1);
    assert!(save_workspace_readme(&ws_path, false, &oversized).is_err());
    fs::write(&readme, &oversized).unwrap();
    let err = read_workspace_readme(&ws_path, false).unwrap_err();
    assert!(err.contains("larger than"), "unexpected error: {err}");

    // A guest process can point README.md at a host file; the preview must not
    // follow it and Save must not replace the link with attacker content.
    let outside = dir.path().join("outside/sentinel.txt");
    fs::create_dir_all(outside.parent().unwrap()).unwrap();
    fs::write(&outside, "untouched\n").unwrap();
    fs::remove_file(&readme).unwrap();
    symlink(&outside, &readme).unwrap();

    let err = read_workspace_readme(&ws_path, false).unwrap_err();
    assert!(err.contains("symlinked"), "unexpected error: {err}");
    let err = save_workspace_readme(&ws_path, false, "overwritten\n").unwrap_err();
    assert!(err.contains("symlinked"), "unexpected error: {err}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "untouched\n");
}

#[test]
fn workspace_readme_images_are_bounded_and_never_follow_symlinked_folders() {
    let dir = TempDir::new("readme-images");
    let ws = dir.path().join("workspaces/box1");
    fs::create_dir_all(&ws).unwrap();
    let ws_path = text(&ws);

    let relative = paste_workspace_readme_image(&ws_path, false, b"\x89PNG\r\n").unwrap();
    assert!(
        relative.starts_with("images/"),
        "unexpected path: {relative}"
    );
    let host_path = ws.join(WORKSPACE_README_DIR).join(&relative);
    assert_eq!(fs::read(&host_path).unwrap(), b"\x89PNG\r\n");
    assert!(paste_workspace_readme_image(&ws_path, false, &[]).is_err());
    assert!(paste_workspace_readme_image(
        &ws_path,
        false,
        &vec![b'a'; MAX_WORKSPACE_README_IMAGE_BYTES as usize + 1]
    )
    .is_err());

    // Replacing `README/images` with a host link must not redirect the write.
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let images = ws.join(WORKSPACE_README_DIR).join("images");
    fs::remove_dir_all(&images).unwrap();
    symlink(&outside, &images).unwrap();
    let err = paste_workspace_readme_image(&ws_path, false, b"png").unwrap_err();
    assert!(err.contains("symlinked"), "unexpected error: {err}");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn restore_rejects_snapshot_symlinks_that_escape_the_workspace() {
    let dir = TempDir::new("restore-symlink-policy");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("sentinel.txt"), "untouched\n").unwrap();

    let ws = dir.path().join("workspaces/box1");
    fs::create_dir_all(ws.join("sub")).unwrap();
    let snap_root = PathBuf::from(workspace_snapshot_dir(&text(&ws), "box1")).join("s1");
    fs::create_dir_all(snap_root.join("sub")).unwrap();

    symlink("/etc", snap_root.join("absolute")).unwrap();
    symlink("../../etc", snap_root.join("sub/parent_escape")).unwrap();
    symlink("sibling.txt", snap_root.join("safe")).unwrap();

    for relative in ["absolute", "sub/parent_escape"] {
        let err = restore_single_file("box1", "s1", &text(&ws), relative)
            .expect_err("escaping snapshot symlink must be refused");
        assert!(err.contains("outside workspace"), "unexpected error: {err}");
        assert!(
            !ws.join(relative).exists(),
            "no link may be planted for {relative}"
        );
    }
    assert_eq!(
        fs::read_to_string(outside.join("sentinel.txt")).unwrap(),
        "untouched\n"
    );

    // A relative target that resolves inside the workspace stays restorable.
    restore_single_file("box1", "s1", &text(&ws), "safe").unwrap();
    assert_eq!(
        fs::read_link(ws.join("safe")).unwrap(),
        PathBuf::from("sibling.txt")
    );
}
