//! Screenshot tooling for GUI environments.
//!
//! The helper runs a GUI app on a display created inside the environment itself,
//! so a full-screen grab is the app and never the host desktop. Every GUI
//! container gets the helper during create; the display packages are the
//! `capture` tool pack, which the caller opts into or the helper installs on
//! its first run.

use crate::provision::tooling::{build_tool_pack_install_script, CAPTURE_TOOL_PACK_ID};
use crate::util::shell::shell_quote;

/// Absolute path of the helper inside the environment.
pub const CAPTURE_HELPER_PATH: &str = "/usr/local/bin/aibox-capture";

/// Default wait for the first window, matching the helper's own default.
pub const DEFAULT_CAPTURE_WAIT_SECS: u64 = 45;

/// Upper bound keeps a capture from hanging the CLI for longer than a task would.
pub const MAX_CAPTURE_WAIT_SECS: u64 = 600;

/// Screenshots keep their own folder inside the shared folder, so they never
/// mix with app downloads and the host reads them without `incus file pull`.
pub fn default_capture_dir(container_workspace_path: &str) -> String {
    format!(
        "{}/screenshots",
        container_workspace_path.trim_end_matches('/')
    )
}

/// Default file for a capture that does not pass `--out`.
pub fn default_capture_path(container_workspace_path: &str) -> String {
    format!(
        "{}/screenshot.png",
        default_capture_dir(container_workspace_path)
    )
}

/// The helper script rendered with the environment's screenshot folder.
pub fn capture_helper_script(container_workspace_path: &str) -> String {
    CAPTURE_HELPER_SCRIPT
        .replace("{{SHOTS}}", &default_capture_dir(container_workspace_path))
        .replace(
            "{{INSTALL_TOOLS}}",
            &build_tool_pack_install_script(&[CAPTURE_TOOL_PACK_ID.to_string()]),
        )
}

/// The helper installed into every GUI environment.
pub const CAPTURE_HELPER_SCRIPT: &str = r#"#!/bin/sh
# aibox-capture — screenshot a GUI app on a private display inside this environment.
#
#   aibox-capture --out {{SHOTS}}/screenshot.png -- firefox about:blank
#   aibox-capture --window --out {{SHOTS}}/window.png -- zenity --info --text=Hi
#   aibox-capture --wayland --out {{SHOTS}}/app.png -- foot
#
# The display is private, so a full-screen grab is the app itself and no window
# matching is needed. Exit 4 means the frame is blank, which is the failure mode
# that otherwise looks like success.
set -eu

OUT={{SHOTS}}/screenshot.png
MODE=x11
RESOLUTION=1440x900
WAIT_SECS=45
CROP_WINDOW=0
MIN_SD=200
DISPLAY_NUM=

usage() {
    echo "usage: aibox-capture [--out PATH] [--window] [--wayland] [--wait SECS] -- <app...>" >&2
    exit 2
}

while [ $# -gt 0 ]; do
    case "$1" in
        --out)
            [ $# -ge 2 ] || usage
            OUT=$2
            shift 2
            ;;
        --window)
            CROP_WINDOW=1
            shift
            ;;
        --wayland)
            MODE=wayland
            shift
            ;;
        --wait)
            [ $# -ge 2 ] || usage
            WAIT_SECS=$2
            shift 2
            ;;
        --)
            shift
            break
            ;;
        *)
            usage
            ;;
    esac
done
[ $# -gt 0 ] || usage

case "$WAIT_SECS" in
    "" | *[!0-9]*)
        echo "aibox-capture: --wait needs a whole number of seconds" >&2
        exit 2
        ;;
esac

require_tool() {
    command -v "$1" >/dev/null 2>&1 && return 0
    # The tool pack is optional at create time, so the first capture installs it.
    if [ "${AIBOX_CAPTURE_TRIED_INSTALL:-0}" = "0" ] && [ "${AIBOX_CAPTURE_NO_INSTALL:-0}" != "1" ]; then
        AIBOX_CAPTURE_TRIED_INSTALL=1
        echo "aibox-capture: installing the missing display tooling (first run only)" >&2
        install_tools
        command -v "$1" >/dev/null 2>&1 && return 0
    fi
    echo "aibox-capture: missing $1; provision it with: aibox capture --install <env>" >&2
    exit 3
}

install_tools() {
{{INSTALL_TOOLS}}
}

RT=$(mktemp -d "${TMPDIR:-/tmp}/aibox-capture.XXXXXX")
chmod 700 "$RT"
# The session may hand us the host runtime dir (owned by another uid),
# which breaks dbus-run-session and the session bus lookup.
export XDG_RUNTIME_DIR=$RT
APP_PID=
WM_PID=
XVFB_PID=
SWAY_PID=
SPAWNED=

stop_group() {
    [ -n "$1" ] || return 0
    # Each spawn owns a process group so app children die with it.
    kill -TERM "-$1" >/dev/null 2>&1 || kill -TERM "$1" >/dev/null 2>&1 || true
}

cleanup() {
    if [ "${AIBOX_CAPTURE_KEEP:-0}" = "1" ]; then
        echo "aibox-capture: kept display $DISPLAY_NUM and logs in $RT" >&2
        return 0
    fi
    stop_group "$APP_PID"
    stop_group "$WM_PID"
    stop_group "$SWAY_PID"
    stop_group "$XVFB_PID"
    rm -rf "$RT"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

spawn() {  # spawn <log> <cmd...>
    log=$1
    shift
    if command -v setsid >/dev/null 2>&1; then
        setsid "$@" >"$log" 2>&1 &
    else
        "$@" >"$log" 2>&1 &
    fi
    SPAWNED=$!
}

run_app() {
    if command -v dbus-run-session >/dev/null 2>&1; then
        spawn "$RT/app.log" dbus-run-session -- "$@"
    else
        spawn "$RT/app.log" "$@"
    fi
    APP_PID=$SPAWNED
}

start_x11() {
    require_tool Xvfb
    require_tool openbox
    require_tool xdotool
    require_tool import
    unset WAYLAND_DISPLAY || true
    n=99
    while [ "$n" -lt 130 ] && [ -e "/tmp/.X$n-lock" ]; do
        n=$((n + 1))
    done
    if [ "$n" -ge 130 ]; then
        echo "aibox-capture: no free X display between :99 and :129" >&2
        exit 3
    fi
    DISPLAY_NUM=":$n"
    export DISPLAY=$DISPLAY_NUM
    spawn "$RT/xvfb.log" Xvfb "$DISPLAY_NUM" -screen 0 "${RESOLUTION}x24"
    XVFB_PID=$SPAWNED
    i=0
    while [ "$i" -lt 50 ]; do
        [ -S "/tmp/.X11-unix/X$n" ] && break
        i=$((i + 1))
        sleep 0.2
    done
    if [ ! -S "/tmp/.X11-unix/X$n" ]; then
        echo "aibox-capture: Xvfb did not start; see $RT/xvfb.log" >&2
        exit 3
    fi
    spawn "$RT/openbox.log" openbox
    WM_PID=$SPAWNED
    sleep 1
}

start_wayland() {
    require_tool sway
    require_tool grim
    export WLR_BACKENDS=headless
    export WLR_LIBINPUT_NO_DEVICES=1
    export WLR_RENDERER=pixman
    spawn "$RT/sway.log" sway
    SWAY_PID=$SPAWNED
    i=0
    while [ "$i" -lt 50 ]; do
        [ -n "$(ls "$RT"/wayland-[0-9]* 2>/dev/null | head -1)" ] && break
        i=$((i + 1))
        sleep 0.2
    done
    WAYLAND_DISPLAY=$(ls "$RT" 2>/dev/null | grep -m1 '^wayland-[0-9]*$') || true
    if [ -z "${WAYLAND_DISPLAY:-}" ]; then
        echo "aibox-capture: sway did not start; see $RT/sway.log" >&2
        exit 3
    fi
    export WAYLAND_DISPLAY
    SWAYSOCK=$(ls "$RT"/sway-ipc.*.sock 2>/dev/null | head -1) || true
    if [ -n "${SWAYSOCK:-}" ]; then
        export SWAYSOCK
        swaymsg output HEADLESS-1 resolution "$RESOLUTION" >/dev/null 2>&1 || true
    fi
}

settle() {
    i=0
    while [ "$i" -lt "$WAIT_SECS" ]; do
        if [ "$MODE" = "x11" ]; then
            if [ -n "$(xdotool search --onlyvisible --name . 2>/dev/null | head -1)" ]; then
                sleep 2
                return 0
            fi
        elif [ -n "${SWAYSOCK:-}" ] && swaymsg -t get_tree 2>/dev/null | grep -q '"app_id"'; then
            sleep 2
            return 0
        fi
        i=$((i + 1))
        sleep 1
    done
    echo "aibox-capture: no window after ${WAIT_SECS}s; app log:" >&2
    tail -20 "$RT/app.log" >&2 || true
    exit 1
}

capture() {
    attempt=0
    while [ "$attempt" -lt 5 ]; do
        if [ "$MODE" = "x11" ]; then
            if ! import -window root "$OUT" 2>"$RT/capture.log"; then
                cat "$RT/capture.log" >&2
                exit 3
            fi
            if [ "$CROP_WINDOW" = "1" ]; then
                wid=$(xdotool search --onlyvisible --name . 2>/dev/null | tail -1) || true
                if [ -n "${wid:-}" ]; then
                    eval "$(xdotool getwindowgeometry --shell "$wid" 2>/dev/null)" || true
                    if [ -n "${WIDTH:-}" ] && [ -n "${HEIGHT:-}" ]; then
                        convert "$OUT" -crop "${WIDTH}x${HEIGHT}+${X:-0}+${Y:-0}" +repage "$OUT"
                    fi
                fi
            fi
        elif ! grim -o HEADLESS-1 "$OUT" 2>"$RT/capture.log"; then
            cat "$RT/capture.log" >&2
            exit 3
        fi
        sd=$(identify -format "%[standard-deviation]" "$OUT" 2>/dev/null | cut -d. -f1) || true
        if [ -n "${sd:-}" ] && [ "$sd" -gt "$MIN_SD" ]; then
            return 0
        fi
        attempt=$((attempt + 1))
        sleep 2
    done
    echo "aibox-capture: frame is blank (sd=${sd:-0}); the app never rendered" >&2
    exit 4
}

require_tool identify
mkdir -p "$(dirname "$OUT")"
if [ "$MODE" = "x11" ]; then
    start_x11
else
    start_wayland
fi
run_app "$@"
settle
capture
printf '%s %s sd=%s mode=%s\n' "$(identify -format "%wx%h" "$OUT")" "$OUT" "$sd" "$MODE"
"#;

/// Writes the helper and its screenshots folder. Cheap by design: no package
/// manager, no network, so every GUI create can afford it.
pub fn build_capture_helper_setup_script(container_workspace_path: &str) -> String {
    format!(
        r#"mkdir -p {shots}
chmod 0777 {shots} >/dev/null 2>&1 || true
mkdir -p /usr/local/bin
printf '%s' {helper} > {target}
chmod 0755 {target}
echo "aibox-capture: helper installed at {target}"
"#,
        shots = default_capture_dir(container_workspace_path),
        helper = shell_quote(&capture_helper_script(container_workspace_path)),
        target = CAPTURE_HELPER_PATH,
    )
}

/// Guest-side installer used by `aibox capture --install`: the capture tool
/// pack's packages, then the helper itself.
///
/// Every step tolerates failure so a create never fails on a missing mirror; the
/// capture command then reports the missing tool and points at `--install`.
pub fn build_capture_install_script(container_workspace_path: &str) -> String {
    format!(
        "set -u\n{packages}\n{helper}",
        packages = build_tool_pack_install_script(&[CAPTURE_TOOL_PACK_ID.to_string()]),
        helper = build_capture_helper_setup_script(container_workspace_path),
    )
}

/// Create-script step that writes the helper into a GUI container. A failure
/// only warns, because an offline create must still finish.
///
/// The display packages are a separate optional step (`provision::tooling`), so
/// this one stays a few file writes and never touches the network.
pub fn build_capture_helper_setup_snippet(container_workspace_path: &str) -> String {
    format!(
        "echo \"@@STAGE:94:Installing screenshot helper (aibox-capture)...\"\n\
         if ! incus exec \"$NAME\" -- sh -c {}; then\n    \
         echo \"[warn] Screenshot helper was not installed; run: aibox capture --install $NAME\" >&2\n\
         fi\n",
        shell_quote(&build_capture_helper_setup_script(container_workspace_path))
    )
}

/// One `aibox capture` invocation, built once and reused by the CLI and tests.
pub struct CaptureCommandSpec<'a> {
    pub out_path: &'a str,
    pub capture_window: bool,
    pub wayland: bool,
    pub wait_secs: u64,
    pub app_command: &'a [String],
}

/// Helper argv, without the surrounding `incus exec`.
pub fn build_capture_argv(spec: &CaptureCommandSpec<'_>) -> Vec<String> {
    let mut argv = vec![
        CAPTURE_HELPER_PATH.to_string(),
        "--out".to_string(),
        spec.out_path.to_string(),
    ];
    if spec.capture_window {
        argv.push("--window".to_string());
    }
    if spec.wayland {
        argv.push("--wayland".to_string());
    }
    argv.push("--wait".to_string());
    argv.push(spec.wait_secs.to_string());
    argv.push("--".to_string());
    argv.extend(spec.app_command.iter().cloned());
    argv
}

/// Parses `--wait`, clamped to one second at the bottom and `MAX` at the top.
pub fn validate_capture_wait_secs(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    let secs = trimmed
        .parse::<u64>()
        .map_err(|_| format!("--wait needs a whole number of seconds, got '{trimmed}'."))?;
    if secs == 0 || secs > MAX_CAPTURE_WAIT_SECS {
        return Err(format!(
            "--wait must be between 1s and {MAX_CAPTURE_WAIT_SECS}s."
        ));
    }
    Ok(secs)
}

/// Rejects an empty or relative target: the path lives inside the environment,
/// where a relative value depends on the exec working directory.
pub fn validate_capture_out_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("--out requires a file path.".to_string());
    }
    if !trimmed.starts_with('/') {
        return Err(format!(
            "--out must be an absolute path inside the environment, got '{trimmed}'."
        ));
    }
    if trimmed.contains('\n') || trimmed.contains('\0') {
        return Err("--out contains characters that cannot be used in a path.".to_string());
    }
    Ok(trimmed.to_string())
}

/// Maps a path inside the environment to the host workspace path so the caller
/// can read the screenshot without `incus file pull`. Returns `None` for paths
/// outside the shared mount.
pub fn map_capture_path_to_host(
    host_workspace_path: &str,
    container_workspace_path: &str,
    container_path: &str,
) -> Option<String> {
    if host_workspace_path.is_empty() {
        return None;
    }
    let suffix = container_path.strip_prefix(container_workspace_path.trim_end_matches('/'))?;
    if !(suffix.is_empty() || suffix.starts_with('/')) {
        return None;
    }
    Some(format!(
        "{}{}",
        host_workspace_path.trim_end_matches('/'),
        suffix
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Legacy mount, still the reference path for older environments.
    const WORKSPACE: &str = "/home/workspace";
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    fn bash_print_quoted(script: &str) -> String {
        let output = Command::new("/bin/bash")
            .arg("-c")
            .arg(format!("printf '%s' {}", shell_quote(script)))
            .output()
            .expect("bash");
        assert!(output.status.success());
        String::from_utf8(output.stdout).expect("utf8")
    }

    #[test]
    fn install_script_survives_shell_quoting_byte_for_byte() {
        let installer = build_capture_install_script(WORKSPACE);
        assert_eq!(bash_print_quoted(&installer), installer);
    }

    #[test]
    fn install_script_targets_the_helper_path_and_known_package_managers() {
        let installer = build_capture_install_script(WORKSPACE);
        assert!(installer.contains("> /usr/local/bin/aibox-capture"));
        assert!(installer.contains("chmod 0755 /usr/local/bin/aibox-capture"));
        for manager in ["apt-get", "pacman", "dnf", "microdnf", "apk"] {
            assert!(installer.contains(manager), "missing {manager}");
        }
        // The helper is single-quote escaped, so compare a marker rather than the raw text.
        assert!(installer.contains("#!/bin/sh"), "helper must be embedded");
        assert!(
            installer.contains(&format!("mkdir -p {}", default_capture_dir(WORKSPACE))),
            "the screenshots directory must exist after provisioning"
        );
    }

    #[test]
    fn default_output_lives_in_its_own_screenshots_folder() {
        assert_eq!(
            default_capture_dir(WORKSPACE),
            "/home/workspace/screenshots"
        );
        assert_eq!(
            default_capture_path(WORKSPACE),
            "/home/workspace/screenshots/screenshot.png"
        );
        assert!(!default_capture_path(WORKSPACE).contains("/download/"));
    }

    #[test]
    fn helper_embeds_its_own_tool_installer() {
        let helper = capture_helper_script(WORKSPACE);
        assert!(!helper.contains("{{"), "placeholder left unrendered");
        assert!(helper.contains("install_tools() {"));
        assert!(helper.contains("apt-get install -y -qq"));
        assert!(helper.contains("AIBOX_CAPTURE_NO_INSTALL"));

        let dir = std::env::temp_dir().join(format!("aibox-helper-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("aibox-capture");
        fs::write(&path, &helper).expect("write helper");
        let status = Command::new("/bin/sh")
            .arg("-n")
            .arg(&path)
            .status()
            .expect("sh -n");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            status.success(),
            "the rendered helper must be valid POSIX sh"
        );
    }

    #[test]
    fn helper_is_posix_sh_with_a_private_display_and_blank_frame_detection() {
        assert!(CAPTURE_HELPER_SCRIPT.starts_with("#!/bin/sh\n"));
        assert!(CAPTURE_HELPER_SCRIPT.contains("Xvfb"));
        assert!(CAPTURE_HELPER_SCRIPT.contains("WLR_BACKENDS=headless"));
        assert!(CAPTURE_HELPER_SCRIPT.contains("import -window root"));
        assert!(CAPTURE_HELPER_SCRIPT.contains("grim -o HEADLESS-1"));
        assert!(CAPTURE_HELPER_SCRIPT.contains("standard-deviation"));
        assert!(CAPTURE_HELPER_SCRIPT.contains("unset WAYLAND_DISPLAY"));
        // The helper must never reach for the host compositor.
        assert!(!CAPTURE_HELPER_SCRIPT.contains("hyprctl"));
    }

    #[test]
    fn helper_default_output_matches_the_shared_screenshots_directory() {
        let helper = capture_helper_script(WORKSPACE);
        assert!(helper.contains(&default_capture_path(WORKSPACE)));
        assert!(!helper.contains("{{SHOTS}}"), "placeholder left unrendered");
        assert!(default_capture_path(WORKSPACE).starts_with(WORKSPACE));
        assert!(capture_helper_script("/root").contains(&default_capture_path("/root")));
    }

    #[test]
    fn default_wait_matches_the_helper() {
        let marker = format!("WAIT_SECS={DEFAULT_CAPTURE_WAIT_SECS}");
        assert!(CAPTURE_HELPER_SCRIPT.contains(&marker));
    }

    #[test]
    fn helper_setup_snippet_writes_the_helper_and_never_fails_the_create() {
        let snippet = build_capture_helper_setup_snippet(WORKSPACE);
        assert!(snippet.contains("incus exec \"$NAME\" -- sh -c "));
        assert!(snippet.contains("aibox capture --install"));
        assert!(snippet.contains("@@STAGE:94"));
        assert!(
            !snippet.contains("@@STAGE:96"),
            "packages are a separate step"
        );
        assert_eq!(snippet.matches("incus exec").count(), 1);
        assert!(snippet.contains("if ! incus exec"));
    }

    #[test]
    fn helper_setup_snippet_hands_the_script_to_sh_verbatim() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aibox-capture-snippet-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        let stub_dir = dir.join("bin");
        fs::create_dir_all(&stub_dir).expect("stub dir");
        let args_path = dir.join("args.bin");

        // The stub records each argument NUL-separated so multi-line payloads
        // survive the round trip and can be compared byte for byte.
        let stub = stub_dir.join("incus");
        fs::write(
            &stub,
            "#!/bin/sh\n{ for a in \"$@\"; do printf '%s\\000' \"$a\"; done; } >> \"$AIBOX_ARGS_OUT\"\nexit 0\n",
        )
        .expect("stub");
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("chmod stub");

        let path_env = format!(
            "{}:{}",
            stub_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let status = Command::new("/bin/bash")
            .arg("-c")
            .arg(build_capture_helper_setup_snippet(WORKSPACE))
            .env("PATH", path_env)
            .env("NAME", "box")
            .env("AIBOX_ARGS_OUT", &args_path)
            .status()
            .expect("bash");
        assert!(status.success());

        let raw = fs::read(&args_path).expect("recorded args");
        let recorded: Vec<String> = raw
            .split(|byte| *byte == 0)
            .filter(|chunk| !chunk.is_empty())
            .map(|chunk| String::from_utf8_lossy(chunk).to_string())
            .collect();
        assert_eq!(
            recorded,
            vec![
                "exec".to_string(),
                "box".to_string(),
                "--".to_string(),
                "sh".to_string(),
                "-c".to_string(),
                build_capture_helper_setup_script(WORKSPACE),
            ],
            "nested quoting must hand the script to sh unchanged"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn argv_orders_helper_flags_and_app_command() {
        let app = vec![
            "zenity".to_string(),
            "--info".to_string(),
            "--text=Hi there".to_string(),
        ];
        let argv = build_capture_argv(&CaptureCommandSpec {
            out_path: "/home/workspace/screenshots/shot.png",
            capture_window: true,
            wayland: false,
            wait_secs: 20,
            app_command: &app,
        });
        assert_eq!(
            argv,
            vec![
                "/usr/local/bin/aibox-capture",
                "--out",
                "/home/workspace/screenshots/shot.png",
                "--window",
                "--wait",
                "20",
                "--",
                "zenity",
                "--info",
                "--text=Hi there",
            ]
        );

        let plain = build_capture_argv(&CaptureCommandSpec {
            out_path: "/tmp/shot.png",
            capture_window: false,
            wayland: true,
            wait_secs: DEFAULT_CAPTURE_WAIT_SECS,
            app_command: &["foot".to_string()],
        });
        assert_eq!(
            plain,
            vec![
                "/usr/local/bin/aibox-capture",
                "--out",
                "/tmp/shot.png",
                "--wayland",
                "--wait",
                "45",
                "--",
                "foot",
            ]
        );
    }

    #[test]
    fn wait_validation_rejects_zero_negative_and_oversized_values() {
        assert_eq!(validate_capture_wait_secs("45"), Ok(45));
        assert_eq!(validate_capture_wait_secs(" 600 "), Ok(600));
        for raw in ["", "0", "-5", "1m", "601", "abc"] {
            assert!(validate_capture_wait_secs(raw).is_err(), "{raw} must fail");
        }
    }

    #[test]
    fn host_path_mapping_only_touches_the_shared_workspace() {
        assert_eq!(
            map_capture_path_to_host(
                "/home/user/aibox/workspaces/box",
                WORKSPACE,
                "/home/workspace/screenshots/a.png"
            ),
            Some("/home/user/aibox/workspaces/box/screenshots/a.png".to_string())
        );
        assert_eq!(
            map_capture_path_to_host("/home/user/ws/", WORKSPACE, "/home/workspace"),
            Some("/home/user/ws".to_string())
        );
        assert_eq!(
            map_capture_path_to_host("", WORKSPACE, "/home/workspace/a.png"),
            None
        );
        assert_eq!(
            map_capture_path_to_host("/home/user/ws", WORKSPACE, "/tmp/a.png"),
            None
        );
        // A sibling directory that merely shares the prefix is not the mount.
        let colliding = format!("{WORKSPACE}-other/a.png");
        assert_eq!(
            map_capture_path_to_host("/home/user/ws", WORKSPACE, &colliding),
            None
        );
        // A `home`-layout mount maps through its own prefix.
        assert_eq!(
            map_capture_path_to_host("/home/user/ws/box", "/home/dev", "/home/dev/shots/a.png"),
            Some("/home/user/ws/box/shots/a.png".to_string())
        );
    }

    #[test]
    fn out_path_validation_requires_an_absolute_path() {
        assert_eq!(
            validate_capture_out_path("/home/workspace/screenshots/a.png"),
            Ok("/home/workspace/screenshots/a.png".to_string())
        );
        for raw in ["", "   ", "shot.png", "./shot.png"] {
            assert!(validate_capture_out_path(raw).is_err(), "{raw} must fail");
        }
    }
}
