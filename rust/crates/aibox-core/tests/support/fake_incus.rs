//! Stateful fake `incus` CLI plus btrfs/session stubs for lifecycle E2E tests.
//!
//! The stub keeps just enough state in plain files to observe command ordering,
//! workspace effects, quotas, snapshots, and rollback without a real Incus
//! daemon, btrfs filesystem, network, or desktop session. Every subcommand the
//! stub does not understand exits with status 99 and prints `unhandled: ...`,
//! so a gap fails the test instead of passing silently.
#![allow(dead_code)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::common::TempDir;

/// Every lifecycle script must finish quickly; a hung stub is a test failure.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(30);

const INCUS_STUB: &str = r##"#!/usr/bin/env bash
set -u

state="${FAKE_INCUS_STATE:?FAKE_INCUS_STATE not set}"
log="${FAKE_INCUS_LOG:?FAKE_INCUS_LOG not set}"
instances="$state/instances"
images="$state/images"
acls="$state/acls"
mkdir -p "$instances" "$images" "$acls"

printf '%s\n' "$*" >> "$log"

cmd="${1:-}"
shift || true

action="$cmd"
case "$cmd" in
    config)
        first="${1:-}"
        if [ "$first" = "device" ]; then
            action="config.device.${2:-}"
        else
            action="config.$first"
        fi
        ;;
    network)
        first="${1:-}"
        second="${2:-}"
        if [ "$first" = "acl" ] && [ "$second" = "rule" ]; then
            action="network.acl.rule.${3:-}"
        else
            action="network.$first.$second"
        fi
        ;;
    snapshot)
        action="snapshot.${1:-}"
        ;;
esac

inject_fail=""
if [ -n "${FAKE_INCUS_FAIL_ON:-}" ]; then
    inject_fail="$FAKE_INCUS_FAIL_ON"
elif [ -f "$state/fail_on" ]; then
    inject_fail="$(cat "$state/fail_on")"
fi
if [ -n "$inject_fail" ] && [ "$action" = "$inject_fail" ]; then
    echo "fake incus: injected failure on '$action'" >&2
    exit 1
fi

instance_dir() {
    printf '%s/%s' "$instances" "$1"
}

instance_status() {
    cat "$(instance_dir "$1")/status" 2>/dev/null || printf 'STOPPED'
}

instance_type() {
    cat "$(instance_dir "$1")/type" 2>/dev/null || printf 'container'
}

device_file() {
    printf '%s/%s/devices/%s' "$instances" "$1" "$2"
}

without_key() {
    awk -v target="$2=" 'index($0, target) != 1' "$1"
}

require_instance() {
    if [ ! -d "$(instance_dir "$1")" ]; then
        echo "Error: Instance \"$1\" not found" >&2
        exit 1
    fi
}

set_config_value() {
    file="$(instance_dir "$1")/config"
    tmp="$file.tmp"
    if [ -f "$file" ]; then
        without_key "$file" "$2" > "$tmp"
    else
        : > "$tmp"
    fi
    printf '%s=%s\n' "$2" "$3" >> "$tmp"
    mv "$tmp" "$file"
}

unset_config_value() {
    file="$(instance_dir "$1")/config"
    [ -f "$file" ] || return 0
    without_key "$file" "$2" > "$file.tmp"
    mv "$file.tmp" "$file"
}

json_escape() {
    printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'
}

print_config_json() {
    local file key value first
    file="$(instance_dir "$1")/config"
    first=1
    if [ -f "$file" ]; then
        while IFS= read -r line; do
            [ -n "$line" ] || continue
            key="${line%%=*}"
            value="${line#*=}"
            if [ "$first" = "1" ]; then first=0; else printf ','; fi
            printf '"%s":"%s"' "$(json_escape "$key")" "$(json_escape "$value")"
        done < "$file"
    fi
}

print_devices_json() {
    local dir file key value first inner
    dir="$(instance_dir "$1")/devices"
    first=1
    if [ -d "$dir" ]; then
        for file in "$dir"/*; do
            [ -f "$file" ] || continue
            if [ "$first" = "1" ]; then first=0; else printf ','; fi
            printf '"%s":{' "$(json_escape "$(basename "$file")")"
            inner=1
            while IFS= read -r line; do
                [ -n "$line" ] || continue
                key="${line%%=*}"
                value="${line#*=}"
                if [ "$inner" = "1" ]; then inner=0; else printf ','; fi
                printf '"%s":"%s"' "$(json_escape "$key")" "$(json_escape "$value")"
            done < "$file"
            printf '}'
        done
    fi
}

print_snapshots_json() {
    local dir file first
    dir="$(instance_dir "$1")/snapshots"
    first=1
    printf '['
    if [ -d "$dir" ]; then
        for file in "$dir"/*; do
            [ -d "$file" ] || continue
            if [ "$first" = "1" ]; then first=0; else printf ','; fi
            printf '{"name":"%s","stateful":false}' "$(json_escape "$(basename "$file")")"
        done
    fi
    printf ']'
}

unhandled() {
    echo "unhandled: $cmd $*" >&2
    exit 99
}

case "$cmd" in
    list)
        format=""
        column=""
        filter=""
        while [ $# -gt 0 ]; do
            case "$1" in
                --format=json) format="json"; shift ;;
                --format) format="${2:-}"; shift 2 ;;
                -f|--format) format="${2:-}"; shift 2 ;;
                -c|--columns) column="${2:-}"; shift 2 ;;
                *) filter="$1"; shift ;;
            esac
        done
        if [ "$format" = "csv" ]; then
            for dir in "$instances"/*; do
                [ -d "$dir" ] || continue
                name="$(basename "$dir")"
                if [ -n "$filter" ] && [ "$filter" != "$name" ]; then continue; fi
                if [ "$column" = "4" ]; then
                    if [ "$(instance_status "$name")" = "RUNNING" ]; then
                        printf '10.0.0.5\n'
                    else
                        printf '\n'
                    fi
                else
                    printf '%s\n' "$(instance_status "$name")"
                fi
            done
        else
            first=1
            printf '['
            for dir in "$instances"/*; do
                [ -d "$dir" ] || continue
                name="$(basename "$dir")"
                if [ -n "$filter" ] && [ "$filter" != "$name" ]; then continue; fi
                case "$(instance_status "$name")" in
                    RUNNING) display_status="Running" ;;
                    *) display_status="Stopped" ;;
                esac
                if [ "$first" = "1" ]; then first=0; else printf ','; fi
                printf '{"name":"%s","type":"%s","status":"%s","config":{' \
                    "$(json_escape "$name")" "$(instance_type "$name")" "$display_status"
                print_config_json "$name"
                printf '},"expanded_devices":{'
                print_devices_json "$name"
                printf '},"snapshots":'
                print_snapshots_json "$name"
                printf '}'
            done
            printf ']\n'
        fi
        ;;
    info)
        name="${1:-}"
        require_instance "$name"
        printf 'Name: %s\n' "$name"
        printf 'Status: %s\n' "$(instance_status "$name")"
        printf 'Type: %s\n' "$(instance_type "$name")"
        ;;
    launch)
        image="${1:-}"
        name="${2:-}"
        if [ -z "$image" ] || [ -z "$name" ]; then
            echo "Error: launch needs an image and a name" >&2
            exit 1
        fi
        shift 2
        dir="$(instance_dir "$name")"
        if [ -d "$dir" ]; then
            echo "Error: Instance \"$name\" already exists" >&2
            exit 1
        fi
        mkdir -p "$dir/devices" "$dir/snapshots"
        printf 'RUNNING\n' > "$dir/status"
        printf 'container\n' > "$dir/type"
        : > "$dir/config"
        while [ $# -gt 0 ]; do
            case "$1" in
                -s|--storage|-p|--profile) shift 2 ;;
                --vm) printf 'virtual-machine\n' > "$dir/type"; shift ;;
                -c|--config)
                    kv="${2:-}"
                    set_config_value "$name" "${kv%%=*}" "${kv#*=}"
                    shift 2
                    ;;
                -d|--device)
                    spec="${2:-}"
                    rest="${spec#*,}"
                    dev="${spec%%,*}"
                    dfile="$(device_file "$name" "$dev")"
                    printf 'type=disk\n' > "$dfile"
                    while [ -n "$rest" ] && [ "$rest" != "$spec" ]; do
                        option="${rest%%,*}"
                        if [ "$option" = "$rest" ]; then
                            rest=""
                        else
                            rest="${rest#*,}"
                        fi
                        printf '%s\n' "$option" >> "$dfile"
                    done
                    shift 2
                    ;;
                *) shift ;;
            esac
        done
        if [ -f "$state/fail_after" ] && [ "$(cat "$state/fail_after")" = "$action" ]; then
            echo "fake incus: injected failure after '$action'" >&2
            exit 1
        fi
        ;;
    copy)
        src="${1:-}"
        dst="${2:-}"
        require_instance "$src"
        shift 2 || true
        rm -rf "$(instance_dir "$dst")"
        cp -a "$(instance_dir "$src")" "$(instance_dir "$dst")"
        mkdir -p "$(instance_dir "$dst")/devices" "$(instance_dir "$dst")/snapshots"
        printf 'STOPPED\n' > "$(instance_dir "$dst")/status"
        ;;
    start)
        name="${1:-}"
        require_instance "$name"
        printf 'RUNNING\n' > "$(instance_dir "$name")/status"
        ;;
    stop)
        name="${1:-}"
        require_instance "$name"
        printf 'STOPPED\n' > "$(instance_dir "$name")/status"
        ;;
    restart)
        name="${1:-}"
        require_instance "$name"
        printf 'RUNNING\n' > "$(instance_dir "$name")/status"
        ;;
    delete)
        name=""
        for arg in "$@"; do
            case "$arg" in
                -*) ;;
                *) name="$arg"; break ;;
            esac
        done
        require_instance "$name"
        rm -rf "$(instance_dir "$name")"
        ;;
    exec)
        name="${1:-}"
        require_instance "$name"
        if [ "$(instance_status "$name")" != "RUNNING" ]; then
            echo "Error: Instance is not running" >&2
            exit 1
        fi
        if [ -f "$state/exec_stdout" ]; then
            cat "$state/exec_stdout"
        fi
        if [ -f "$state/exec_stderr" ]; then
            cat "$state/exec_stderr" >&2
        fi
        if [ -f "$state/exec_exit" ]; then
            exit "$(cat "$state/exec_exit")"
        fi
        exit 0
        ;;
    file)
        if [ "${1:-}" != "push" ]; then unhandled; fi
        src="${2:-}"
        dest="${3:-}"
        name="${dest%%/*}"
        remote="${dest#*/}"
        require_instance "$name"
        if [ ! -f "$src" ]; then
            echo "Error: source file missing" >&2
            exit 1
        fi
        mkdir -p "$(instance_dir "$name")/files/$(dirname "$remote")"
        cp "$src" "$(instance_dir "$name")/files/$remote"
        ;;
    image)
        sub="${1:-}"
        case "$sub" in
            info)
                alias="${2:-}"
                [ -f "$images/$alias" ] || exit 1
                printf 'Architecture: x86_64\nAlias: %s\n' "$alias"
                ;;
            copy|import)
                shift || true
                alias=""
                while [ $# -gt 0 ]; do
                    case "$1" in
                        --alias) alias="${2:-}"; shift 2 ;;
                        *) shift ;;
                    esac
                done
                if [ -z "$alias" ]; then
                    echo "Error: image alias missing" >&2
                    exit 1
                fi
                : > "$images/$alias"
                ;;
            export)
                alias="${2:-}"
                out="${3:-}"
                [ -f "$images/$alias" ] || exit 1
                printf 'fake image %s\n' "$alias" | gzip -c > "$out"
                ;;
            *) unhandled ;;
        esac
        ;;
    config)
        sub="${1:-}"
        shift || true
        case "$sub" in
            set)
                name="${1:-}"
                shift || true
                require_instance "$name"
                for kv in "$@"; do
                    set_config_value "$name" "${kv%%=*}" "${kv#*=}"
                done
                ;;
            unset)
                name="${1:-}"
                shift || true
                require_instance "$name"
                for key in "$@"; do
                    unset_config_value "$name" "$key"
                done
                ;;
            show)
                name="${1:-}"
                require_instance "$name"
                printf 'name: %s\n' "$name"
                if [ -f "$(instance_dir "$name")/config" ]; then
                    while IFS= read -r line; do
                        [ -n "$line" ] || continue
                        printf '  %s: %s\n' "${line%%=*}" "${line#*=}"
                    done < "$(instance_dir "$name")/config"
                fi
                ;;
            get)
                name="${1:-}"
                key="${2:-}"
                require_instance "$name"
                file="$(instance_dir "$name")/config"
                if [ -f "$file" ]; then
                    awk -v target="$key=" \
                        'index($0, target) == 1 { print substr($0, length(target) + 1); exit }' \
                        "$file"
                fi
                ;;
            device)
                dsub="${1:-}"
                shift || true
                case "$dsub" in
                    add)
                        name="${1:-}"
                        dev="${2:-}"
                        dtype="${3:-}"
                        shift 3 || true
                        require_instance "$name"
                        dfile="$(device_file "$name" "$dev")"
                        mkdir -p "$(dirname "$dfile")"
                        printf 'type=%s\n' "$dtype" > "$dfile"
                        for kv in "$@"; do
                            printf '%s\n' "$kv" >> "$dfile"
                        done
                        ;;
                    remove)
                        name="${1:-}"
                        dev="${2:-}"
                        require_instance "$name"
                        rm -f "$(device_file "$name" "$dev")"
                        ;;
                    set)
                        name="${1:-}"
                        dev="${2:-}"
                        shift 2 || true
                        require_instance "$name"
                        dfile="$(device_file "$name" "$dev")"
                        if [ ! -f "$dfile" ]; then
                            echo "Error: device not found" >&2
                            exit 1
                        fi
                        for kv in "$@"; do
                            key="${kv%%=*}"
                            without_key "$dfile" "$key" > "$dfile.tmp"
                            printf '%s\n' "$kv" >> "$dfile.tmp"
                            mv "$dfile.tmp" "$dfile"
                        done
                        ;;
                    override)
                        name="${1:-}"
                        dev="${2:-}"
                        shift 2 || true
                        require_instance "$name"
                        dfile="$(device_file "$name" "$dev")"
                        mkdir -p "$(dirname "$dfile")"
                        [ -f "$dfile" ] || printf 'type=disk\n' > "$dfile"
                        for kv in "$@"; do
                            key="${kv%%=*}"
                            without_key "$dfile" "$key" > "$dfile.tmp"
                            printf '%s\n' "$kv" >> "$dfile.tmp"
                            mv "$dfile.tmp" "$dfile"
                        done
                        ;;
                    get)
                        name="${1:-}"
                        dev="${2:-}"
                        key="${3:-}"
                        require_instance "$name"
                        dfile="$(device_file "$name" "$dev")"
                        [ -f "$dfile" ] || exit 1
                        value="$(awk -v target="$key=" \
                            'index($0, target) == 1 { print substr($0, length(target) + 1); exit }' \
                            "$dfile")"
                        [ -n "$value" ] || exit 1
                        printf '%s\n' "$value"
                        ;;
                    show)
                        name="${1:-}"
                        require_instance "$name"
                        for file in "$(instance_dir "$name")"/devices/*; do
                            [ -f "$file" ] || continue
                            printf '%s:\n' "$(basename "$file")"
                            sed 's/^/  /' "$file"
                        done
                        ;;
                    *) unhandled ;;
                esac
                ;;
            *) unhandled ;;
        esac
        ;;
    network)
        if [ "${1:-}" != "acl" ]; then unhandled; fi
        shift || true
        asub="${1:-}"
        shift || true
        case "$asub" in
            create)
                acl="${1:-}"
                if [ -z "$acl" ]; then
                    echo "Error: ACL name missing" >&2
                    exit 1
                fi
                mkdir -p "$acls/$acl"
                : > "$acls/$acl/rules"
                ;;
            delete)
                acl="${1:-}"
                rm -rf "$acls/$acl"
                ;;
            rule)
                rsub="${1:-}"
                shift || true
                case "$rsub" in
                    add)
                        acl="${1:-}"
                        shift || true
                        if [ ! -d "$acls/$acl" ]; then
                            echo "Error: ACL not found" >&2
                            exit 1
                        fi
                        printf '%s\n' "$*" >> "$acls/$acl/rules"
                        ;;
                    remove)
                        acl="${1:-}"
                        shift || true
                        if [ ! -d "$acls/$acl" ]; then exit 1; fi
                        awk -v want="$*" '$0 != want' "$acls/$acl/rules" > "$acls/$acl/rules.tmp"
                        mv "$acls/$acl/rules.tmp" "$acls/$acl/rules"
                        ;;
                    *) unhandled ;;
                esac
                ;;
            *) unhandled ;;
        esac
        ;;
    snapshot)
        sub="${1:-}"
        shift || true
        name="${1:-}"
        case "$sub" in
            create)
                snap="${2:-}"
                require_instance "$name"
                if [ -z "$snap" ]; then
                    echo "Error: snapshot name missing" >&2
                    exit 1
                fi
                mkdir -p "$(instance_dir "$name")/snapshots/$snap"
                ;;
            list)
                require_instance "$name"
                if [ -d "$(instance_dir "$name")/snapshots" ]; then
                    for snap_dir in "$(instance_dir "$name")"/snapshots/*; do
                        [ -d "$snap_dir" ] || continue
                        basename "$snap_dir"
                    done
                fi
                ;;
            restore)
                snap="${2:-}"
                require_instance "$name"
                if [ ! -d "$(instance_dir "$name")/snapshots/$snap" ]; then
                    echo "Error: Snapshot not found" >&2
                    exit 1
                fi
                ;;
            delete)
                snap="${2:-}"
                require_instance "$name"
                if [ ! -d "$(instance_dir "$name")/snapshots/$snap" ]; then
                    echo "Error: Snapshot not found" >&2
                    exit 1
                fi
                rm -rf "$(instance_dir "$name")/snapshots/$snap"
                ;;
            *) unhandled ;;
        esac
        ;;
    export)
        name="${1:-}"
        out="${2:-}"
        shift 2 || true
        require_instance "$name"
        compression="gzip"
        while [ $# -gt 0 ]; do
            case "$1" in
                --compression) compression="${2:-}"; shift 2 ;;
                *) shift ;;
            esac
        done
        mkdir -p "$(dirname "$out")"
        case "$compression" in
            gzip)
                tar -czf "$out" -C "$state" "instances/$name"
                ;;
            zstd)
                if ! command -v zstd >/dev/null 2>&1; then
                    echo "fake incus: zstd is unavailable" >&2
                    exit 1
                fi
                tar --use-compress-program=zstd -cf "$out" -C "$state" "instances/$name"
                ;;
            *)
                echo "fake incus: unsupported compression $compression" >&2
                exit 1
                ;;
        esac
        ;;
    import)
        archive="${1:-}"
        name="${2:-}"
        if [ -z "$archive" ] || [ -z "$name" ]; then
            echo "Error: import needs an archive and a name" >&2
            exit 1
        fi
        if [ ! -s "$archive" ]; then
            echo "Error: archive missing or empty" >&2
            exit 1
        fi
        dir="$(instance_dir "$name")"
        rm -rf "$dir"
        mkdir -p "$dir/devices" "$dir/snapshots"
        printf 'STOPPED\n' > "$dir/status"
        printf 'container\n' > "$dir/type"
        : > "$dir/config"
        ;;
    *)
        unhandled
        ;;
esac
"##;

const BTRFS_STUB: &str = r##"#!/usr/bin/env bash
set -u
printf '%s\n' "$*" >> "${FAKE_BTRFS_LOG:?FAKE_BTRFS_LOG not set}"
case "${1:-}:${2:-}" in
    subvolume:create)
        mkdir -p "$3"
        ;;
    subvolume:snapshot)
        if [ "${3:-}" = "-r" ]; then
            src="${4:-}"
            dst="${5:-}"
        else
            src="${3:-}"
            dst="${4:-}"
        fi
        mkdir -p "$dst"
        cp -a "$src/." "$dst/" 2>/dev/null || true
        ;;
    subvolume:delete)
        rm -rf "$3"
        ;;
    subvolume:show)
        printf 'Generation: 1\n'
        ;;
    property:set)
        ;;
    *)
        echo "unhandled: btrfs $*" >&2
        exit 99
        ;;
esac
"##;

const STAT_STUB: &str = r##"#!/usr/bin/env bash
set -u
if [ "${1:-}" = "-f" ] && [ "${2:-}" = "-c" ] && [ "${3:-}" = "%T" ]; then
    printf 'btrfs\n'
    exit 0
fi
if [ "${1:-}" = "-c" ] && [ "${2:-}" = "%i" ]; then
    if [ -e "${3:-}" ]; then
        printf '256\n'
        exit 0
    fi
    exit 1
fi
exec /usr/bin/stat "$@"
"##;

const SCRIPT_STUB: &str = r##"#!/bin/sh
exec bash -c "$4"
"##;

const SLEEP_STUB: &str = r##"#!/bin/sh
exit 0
"##;

const SETFACL_STUB: &str = r##"#!/bin/sh
printf 'setfacl %s\n' "$*" >> "${FAKE_ACL_LOG:?FAKE_ACL_LOG not set}"
exit 0
"##;

const XHOST_STUB: &str = r##"#!/bin/sh
printf 'xhost %s\n' "$*" >> "${FAKE_ACL_LOG:?FAKE_ACL_LOG not set}"
exit 0
"##;

/// A throwaway host environment with a stateful `incus` on `PATH`.
pub struct FakeIncus {
    root: TempDir,
}

impl FakeIncus {
    pub fn new() -> Self {
        let root = TempDir::new_preferred("fake-incus");
        let fake = Self { root };
        fs::create_dir_all(fake.bin_dir()).expect("create fake incus bin directory");
        for (name, content) in stubs() {
            write_executable(&fake.bin_dir().join(name), content);
        }
        for dir in [
            fake.home_dir(),
            fake.tmp_dir(),
            fake.config_dir(),
            fake.runtime_dir(),
            fake.project_dir(),
            fake.state_dir().join("instances"),
            fake.state_dir().join("images"),
            fake.state_dir().join("acls"),
            fake.backups_dir(),
            fake.workspace_base(),
        ] {
            fs::create_dir_all(dir).expect("create fake incus directory");
        }
        fs::write(fake.log_path(), "").expect("create fake incus log");
        fs::write(fake.btrfs_log_path(), "").expect("create fake btrfs log");
        fs::write(fake.acl_log_path(), "").expect("create fake acl log");
        fake
    }

    /// A command already pointed at the fake host environment (PATH, HOME, TMPDIR).
    pub fn command(&self) -> Command {
        let mut command = Command::new("bash");
        self.configure(&mut command);
        command
    }

    /// Runs `bash -c <script>` and fails the test if it exceeds the script timeout.
    pub fn run_script(&self, script: &str) -> Output {
        let mut command = self.command();
        command
            .arg("-c")
            .arg(script)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        run_with_timeout(command)
    }

    /// Seed a running container with a root device, as `incus launch` would.
    pub fn seed_running_container(&self, name: &str) {
        let output = self.run_script(&format!(
            "incus launch images:archlinux {name} -s default -p default -d root,size=20GiB"
        ));
        assert!(
            output.status.success(),
            "seed launch failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    pub fn root(&self) -> &Path {
        self.root.path()
    }

    pub fn workspace_base(&self) -> PathBuf {
        self.project_dir().join("workspaces")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.root.path().join("backups")
    }

    pub fn state_dir(&self) -> PathBuf {
        self.root.path().join("state")
    }

    pub fn log(&self) -> String {
        fs::read_to_string(self.log_path()).unwrap_or_default()
    }

    /// Canned `incus exec` output for service/health tests that do not run the
    /// command inside the container themselves.
    pub fn set_exec_output(&self, stdout: &str, stderr: &str, exit_code: i32) {
        fs::write(self.state_dir().join("exec_stdout"), stdout).expect("write exec_stdout");
        fs::write(self.state_dir().join("exec_stderr"), stderr).expect("write exec_stderr");
        fs::write(self.state_dir().join("exec_exit"), exit_code.to_string())
            .expect("write exec_exit");
    }

    pub fn clear_exec_output(&self) {
        for name in ["exec_stdout", "exec_stderr", "exec_exit"] {
            let _ = fs::remove_file(self.state_dir().join(name));
        }
    }

    /// Names of every instance currently present in the fake daemon.
    pub fn instance_names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.state_dir().join("instances"))
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.path().is_dir())
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    pub fn btrfs_log(&self) -> String {
        fs::read_to_string(self.btrfs_log_path()).unwrap_or_default()
    }

    pub fn acl_log(&self) -> String {
        fs::read_to_string(self.acl_log_path()).unwrap_or_default()
    }

    pub fn instance_exists(&self, name: &str) -> bool {
        self.instance_dir(name).is_dir()
    }

    pub fn instance_status(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.instance_dir(name).join("status"))
            .ok()
            .map(|value| value.trim().to_string())
    }

    pub fn instance_config(&self, name: &str) -> String {
        fs::read_to_string(self.instance_dir(name).join("config")).unwrap_or_default()
    }

    pub fn instance_device(&self, name: &str, device: &str) -> Option<String> {
        fs::read_to_string(self.instance_dir(name).join("devices").join(device)).ok()
    }

    pub fn snapshot_exists(&self, name: &str, snapshot: &str) -> bool {
        self.instance_dir(name)
            .join("snapshots")
            .join(snapshot)
            .is_dir()
    }

    pub fn acl_exists(&self, name: &str) -> bool {
        self.state_dir().join("acls").join(name).is_dir()
    }

    pub fn acl_rules(&self, name: &str) -> String {
        fs::read_to_string(self.state_dir().join("acls").join(name).join("rules"))
            .unwrap_or_default()
    }

    /// Inject a failure into the stub for one action such as `launch`
    /// or `config.device.add`.
    pub fn set_fail_on(&self, subcommand: &str) {
        fs::write(self.state_dir().join("fail_on"), subcommand).expect("write fail_on");
    }

    pub fn clear_fail_on(&self) {
        let _ = fs::remove_file(self.state_dir().join("fail_on"));
    }

    /// Injects a failure *after* the action ran, so the action's side effects
    /// are visible. `launch` therefore leaves a created instance behind.
    pub fn set_fail_after(&self, subcommand: &str) {
        fs::write(self.state_dir().join("fail_after"), subcommand).expect("write fail_after");
    }

    pub fn clear_fail_after(&self) {
        let _ = fs::remove_file(self.state_dir().join("fail_after"));
    }

    fn configure(&self, command: &mut Command) {
        let path_env = format!(
            "{}:{}",
            self.bin_dir().display(),
            std::env::var("PATH").unwrap_or_default()
        );
        command
            .env("PATH", path_env)
            .env("HOME", self.home_dir())
            .env("TMPDIR", self.tmp_dir())
            .env("XDG_CONFIG_HOME", self.config_dir())
            .env("XDG_RUNTIME_DIR", self.runtime_dir())
            .env("FAKE_INCUS_STATE", self.state_dir())
            .env("FAKE_INCUS_LOG", self.log_path())
            .env("FAKE_BTRFS_LOG", self.btrfs_log_path())
            .env("FAKE_ACL_LOG", self.acl_log_path())
            .env_remove("FAKE_INCUS_FAIL_ON")
            .env_remove("DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .current_dir(self.project_dir());
    }

    fn bin_dir(&self) -> PathBuf {
        self.root.path().join("bin")
    }

    pub fn home_dir(&self) -> PathBuf {
        self.root.path().join("home")
    }

    fn tmp_dir(&self) -> PathBuf {
        self.root.path().join("tmp")
    }

    pub fn config_dir(&self) -> PathBuf {
        self.root.path().join("config")
    }

    fn runtime_dir(&self) -> PathBuf {
        self.root.path().join("runtime")
    }

    pub fn project_dir(&self) -> PathBuf {
        self.root.path().join("project")
    }

    fn instance_dir(&self, name: &str) -> PathBuf {
        self.state_dir().join("instances").join(name)
    }

    fn log_path(&self) -> PathBuf {
        self.root.path().join("incus.log")
    }

    fn btrfs_log_path(&self) -> PathBuf {
        self.root.path().join("btrfs.log")
    }

    fn acl_log_path(&self) -> PathBuf {
        self.root.path().join("acl.log")
    }
}

fn stubs() -> [(&'static str, &'static str); 7] {
    [
        ("incus", INCUS_STUB),
        ("btrfs", BTRFS_STUB),
        ("stat", STAT_STUB),
        ("script", SCRIPT_STUB),
        ("sleep", SLEEP_STUB),
        ("setfacl", SETFACL_STUB),
        ("xhost", XHOST_STUB),
    ]
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|e| panic!("chmod {}: {e}", path.display()));
}

fn run_with_timeout(mut command: Command) -> Output {
    let mut child = command.spawn().expect("spawn fake lifecycle script");
    let deadline = Instant::now() + SCRIPT_TIMEOUT;
    loop {
        match child.try_wait().expect("poll fake lifecycle script") {
            Some(_) => return child.wait_with_output().expect("collect script output"),
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("fake lifecycle script exceeded {SCRIPT_TIMEOUT:?}");
            }
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
}
