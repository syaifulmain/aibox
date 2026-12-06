//! Optional non-root default user provisioning and exec-flag helpers.

use std::sync::OnceLock;

use regex::Regex;

use crate::provision::ProvisionError;
use crate::util::shell::shell_quote;

/// Non-root login user persisted on an environment via `user.aibox.*` config keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginUser {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
}

impl LoginUser {
    pub fn home(&self) -> String {
        format!("/home/{}", self.name)
    }
}

/// Request to create (or reuse) a non-root default user during environment creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUserSpec {
    pub name: String,
    pub has_sudo: bool,
    pub preferred_uid: u32,
}

pub const FALLBACK_LOGIN_USERNAME: &str = "dev";
pub const MAX_LOGIN_USERNAME_LEN: usize = 32;
pub const EXEC_READY_TIMEOUT_SECS: u32 = 60;

/// Seeds a mounted home from the image's `/etc/skel` when it still has no
/// login startup files.
///
/// New-layout environments mount the shared folder over `/home/<user>` (or
/// `/root`) before `useradd -m` runs, so the account never gets the image's
/// `.profile`/`.bashrc`. Login shells then lose the distro PATH setup that
/// makes installed tools in `~/.local/bin` reachable. Copying only missing
/// files keeps user edits and installer-appended lines intact.
pub const HOME_BOOTSTRAP_SNIPPET: &str = r#"if [ -d /etc/skel ] && [ -n "${HOME:-}" ] && [ "$HOME" != "/" ] \
    && [ ! -e "$HOME/.profile" ] && [ ! -e "$HOME/.bash_profile" ] && [ ! -e "$HOME/.bash_login" ]; then
    for _aibox_skel in /etc/skel/.[!.]* /etc/skel/..?* /etc/skel/*; do
        [ -e "$_aibox_skel" ] || continue
        _aibox_name=${_aibox_skel##*/}
        [ -e "$HOME/$_aibox_name" ] || cp -R "$_aibox_skel" "$HOME/$_aibox_name" 2>/dev/null || true
    done
fi"#;

const RESERVED_USERNAMES: &[&str] = &["root", "workspace", "nobody", "daemon", "bin", "sys"];

/// Validates a Linux username for the non-root default user.
pub fn validate_login_username(raw_name: &str) -> Result<String, ProvisionError> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^[a-z_][a-z0-9_-]{0,31}$").expect("valid login username regex")
    });
    let trimmed = raw_name.trim();
    if !re.is_match(trimmed) || RESERVED_USERNAMES.contains(&trimmed) {
        return Err(ProvisionError::InvalidLoginUser);
    }
    Ok(trimmed.to_string())
}

/// Derives a valid default username from the host `$USER` value.
pub fn derive_default_login_username(host_user: &str) -> String {
    let trimmed = host_user.trim();
    if trimmed.is_empty() {
        return FALLBACK_LOGIN_USERNAME.to_string();
    }
    let mut sanitized = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '-' || lower == '_' {
            sanitized.push(lower);
        } else {
            sanitized.push('-');
        }
    }
    if sanitized
        .chars()
        .next()
        .is_none_or(|ch| !(ch.is_ascii_lowercase() || ch == '_'))
    {
        sanitized.insert(0, '_');
    }
    let truncated: String = sanitized.chars().take(MAX_LOGIN_USERNAME_LEN).collect();
    validate_login_username(&truncated).unwrap_or_else(|_| FALLBACK_LOGIN_USERNAME.to_string())
}

/// Builds `incus exec` arguments that run the session as `user`.
pub fn build_exec_user_args(user: &LoginUser) -> Vec<String> {
    vec![
        "--user".to_string(),
        user.uid.to_string(),
        "--group".to_string(),
        user.gid.to_string(),
        "--env".to_string(),
        format!("HOME={}", user.home()),
        "--env".to_string(),
        format!("USER={}", user.name),
        "--env".to_string(),
        format!("LOGNAME={}", user.name),
    ]
}

/// Builds shell-quoted `incus exec` user flags with a leading space.
pub fn build_exec_user_shell_flags(user: &LoginUser) -> String {
    let uid_text = user.uid.to_string();
    let gid_text = user.gid.to_string();
    let home_env = format!("HOME={}", user.home());
    let user_env = format!("USER={}", user.name);
    let logname_env = format!("LOGNAME={}", user.name);
    format!(
        " --user {} --group {} --env {} --env {} --env {}",
        shell_quote(&uid_text),
        shell_quote(&gid_text),
        shell_quote(&home_env),
        shell_quote(&user_env),
        shell_quote(&logname_env),
    )
}

/// Generates the bash snippet appended to the create script to provision `spec`.
pub fn build_create_user_snippet(spec: &NewUserSpec) -> String {
    let quoted_name = shell_quote(&spec.name);
    let want_sudo = if spec.has_sudo { "1" } else { "0" };
    let inner = r#"set -eu; u="$1"; pref="$2"; want_sudo="$3"
uid_taken() {
    if command -v getent >/dev/null 2>&1; then
        getent passwd "$1" >/dev/null 2>&1
    else
        grep -q "^[^:]*:[^:]*:$1:" /etc/passwd
    fi
}
shell=/bin/sh; [ -x /bin/bash ] && shell=/bin/bash
if ! id "$u" >/dev/null 2>&1; then
    if command -v useradd >/dev/null 2>&1; then
        if uid_taken "$pref"; then useradd -m -U -s "$shell" "$u"; else useradd -m -U -u "$pref" -s "$shell" "$u"; fi
    elif command -v adduser >/dev/null 2>&1; then
        if uid_taken "$pref"; then adduser -D -s "$shell" "$u"; else adduser -D -u "$pref" -s "$shell" "$u"; fi
    else
        echo "No useradd/adduser in this image." >&2
        exit 1
    fi
fi
if [ "$want_sudo" = 1 ]; then
    if ! command -v sudo >/dev/null 2>&1; then
        {
            if command -v apt-get >/dev/null 2>&1; then
                DEBIAN_FRONTEND=noninteractive apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq sudo
            elif command -v pacman >/dev/null 2>&1; then
                pacman -Sy --noconfirm --needed sudo
            elif command -v dnf >/dev/null 2>&1; then
                dnf -y -q install sudo
            elif command -v apk >/dev/null 2>&1; then
                apk add --no-cache sudo
            else
                false
            fi
        } >/dev/null 2>&1 || echo "Warning: could not install sudo; '$u' has no sudo access." >&2
    fi
    mkdir -p /etc/sudoers.d
    printf '%s ALL=(ALL) NOPASSWD:ALL\n' "$u" > /etc/sudoers.d/90-aibox-user
    chmod 0440 /etc/sudoers.d/90-aibox-user
fi"#;
    let quoted_inner = shell_quote(inner);
    let home = format!("/home/{}", spec.name);
    let quoted_home = shell_quote(&home);
    let quoted_download = shell_quote(&format!("{home}/download"));
    let quoted_screenshots = shell_quote(&format!("{home}/screenshots"));
    let quoted_bootstrap = shell_quote(HOME_BOOTSTRAP_SNIPPET);
    // The home root stays owned by the host user: it is a Btrfs subvolume, and
    // an unprivileged `btrfs subvolume snapshot` only works when the caller
    // owns the source. Chowning only the writable folders keeps snapshots and
    // template clones working; the 0777 home is still writable by the login
    // user, and the files the bootstrap copies are created as that user.
    format!(
        "echo \"@@STAGE:94:Creating user '{name}'...\"\n\
         for _ in $(seq 1 {EXEC_READY_TIMEOUT_SECS}); do incus exec \"$NAME\" -- true >/dev/null 2>&1 && break; sleep 1; done\n\
         incus exec \"$NAME\" -- sh -c {quoted_inner} aibox-user {quoted_name} {uid} {want_sudo}\n\
         AIBOX_UID=$(incus exec \"$NAME\" -- id -u {quoted_name})\n\
         AIBOX_GID=$(incus exec \"$NAME\" -- id -g {quoted_name})\n\
         incus config set \"$NAME\" user.aibox.user={quoted_name} user.aibox.uid=\"$AIBOX_UID\" user.aibox.gid=\"$AIBOX_GID\"\n\
         incus exec \"$NAME\" -- chown \"$AIBOX_UID:$AIBOX_GID\" {quoted_download} {quoted_screenshots} >/dev/null 2>&1 || true\n\
         incus exec \"$NAME\" --user \"$AIBOX_UID\" --group \"$AIBOX_GID\" --env HOME={quoted_home} -- sh -c {quoted_bootstrap} >/dev/null 2>&1 || true\n",
        name = spec.name,
        uid = spec.preferred_uid,
    )
}

/// Ensures `XDG_RUNTIME_DIR` inside the container is owned by `user` so desktop
/// and audio sockets created under `/run/user/<uid>` remain accessible.
pub fn build_runtime_dir_owner_snippet(
    environment_name: &str,
    user: &LoginUser,
    session_env: &[(String, String)],
) -> String {
    let Some((_, runtime_dir)) = session_env.iter().find(|(key, _)| key == "XDG_RUNTIME_DIR")
    else {
        return String::new();
    };
    if runtime_dir.trim().is_empty() {
        return String::new();
    }
    let quoted_name = shell_quote(environment_name);
    let quoted_dir = shell_quote(runtime_dir);
    format!(
        "incus exec {quoted_name} -- sh -c 'mkdir -p \"$1\" && chown -R \"$2:$3\" \"$1\" && chmod 0700 \"$1\"' aibox-rt {quoted_dir} {} {} >/dev/null 2>&1 || true",
        user.uid, user.gid
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_login_username_accepts_and_rejects_correctly() {
        assert_eq!(validate_login_username("dev").unwrap(), "dev");
        assert_eq!(validate_login_username("  demo_1-a ").unwrap(), "demo_1-a");
        assert_eq!(validate_login_username("_bot").unwrap(), "_bot");

        for bad in [
            "",
            "root",
            "workspace",
            "nobody",
            "daemon",
            "bin",
            "sys",
            "Root",
            "1user",
            "-user",
            "user.name",
            "a".repeat(33).as_str(),
        ] {
            assert_eq!(
                validate_login_username(bad).unwrap_err(),
                ProvisionError::InvalidLoginUser,
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn derive_default_login_username_sanitizes_host_user() {
        assert_eq!(derive_default_login_username("Demo.User"), "demo-user");
        assert_eq!(derive_default_login_username("root"), "dev");
        assert_eq!(derive_default_login_username("workspace"), "dev");
        assert_eq!(derive_default_login_username("123alice"), "_123alice");
        assert_eq!(derive_default_login_username(""), "dev");
    }

    #[test]
    fn build_exec_user_args_and_shell_flags_match_expected_format() {
        let user = LoginUser {
            name: "dev".to_string(),
            uid: 1000,
            gid: 1000,
        };
        assert_eq!(
            build_exec_user_args(&user),
            vec![
                "--user",
                "1000",
                "--group",
                "1000",
                "--env",
                "HOME=/home/dev",
                "--env",
                "USER=dev",
                "--env",
                "LOGNAME=dev",
            ]
        );
        let flags = build_exec_user_shell_flags(&user);
        assert!(flags.starts_with(" --user "));
        assert!(flags.contains("'HOME=/home/dev'"));
        assert!(flags.contains("'USER=dev'"));
        assert!(flags.contains("'LOGNAME=dev'"));
    }

    #[test]
    fn build_create_user_snippet_includes_useradd_uid_and_conditional_sudo() {
        let with_sudo = build_create_user_snippet(&NewUserSpec {
            name: "dev".to_string(),
            has_sudo: true,
            preferred_uid: 1000,
        });
        assert!(with_sudo.ends_with('\n'));
        assert!(with_sudo.contains("useradd -m -U -u"));
        assert!(with_sudo.contains("user.aibox.uid="));
        assert!(with_sudo.contains("90-aibox-user"));
        assert!(with_sudo.contains("aibox-user 'dev' 1000 1"));
        assert!(with_sudo.contains(
            "chown \"$AIBOX_UID:$AIBOX_GID\" '/home/dev/download' '/home/dev/screenshots'"
        ));
        assert!(!with_sudo.contains("chown \"$AIBOX_UID:$AIBOX_GID\" '/home/dev'"));
        assert!(with_sudo.contains("--env HOME='/home/dev' -- sh -c"));

        let without_sudo = build_create_user_snippet(&NewUserSpec {
            name: "dev".to_string(),
            has_sudo: false,
            preferred_uid: 1000,
        });
        assert!(without_sudo.contains("aibox-user 'dev' 1000 0"));
        assert!(without_sudo.contains("if [ \"$want_sudo\" = 1 ]"));
    }

    #[test]
    fn home_bootstrap_only_seeds_missing_skeleton_files() {
        let snippet = HOME_BOOTSTRAP_SNIPPET;
        assert!(snippet.contains("/etc/skel"));
        assert!(snippet.contains("[ ! -e \"$HOME/.profile\" ]"));
        assert!(snippet.contains("[ ! -e \"$HOME/.bash_profile\" ]"));
        assert!(snippet.contains("[ ! -e \"$HOME/.bash_login\" ]"));
        assert!(snippet.contains("[ \"$HOME\" != \"/\" ]"));
        assert!(snippet.contains("[ -e \"$HOME/$_aibox_name\" ] || cp -R"));
        assert!(!snippet.contains('\''));
    }

    #[test]
    fn build_runtime_dir_owner_snippet_handles_present_and_absent_xdg_runtime_dir() {
        let user = LoginUser {
            name: "dev".to_string(),
            uid: 1000,
            gid: 1000,
        };
        assert_eq!(build_runtime_dir_owner_snippet("box", &user, &[]), "");
        let script = build_runtime_dir_owner_snippet(
            "box",
            &user,
            &[("XDG_RUNTIME_DIR".to_string(), "/run/user/1000".to_string())],
        );
        assert!(script.contains("chown -R \"$2:$3\" \"$1\""));
        assert!(script.contains("'/run/user/1000' 1000 1000"));
    }

    #[test]
    fn runtime_dir_snippet_ignores_blank_or_unrelated_session_values() {
        let user = LoginUser {
            name: "dev".to_string(),
            uid: 1000,
            gid: 1000,
        };
        for session_env in [
            vec![("XDG_RUNTIME_DIR".to_string(), "   ".to_string())],
            vec![("XDG_RUNTIME_DIR".to_string(), String::new())],
            vec![("OTHER".to_string(), "/run/user/1000".to_string())],
        ] {
            assert_eq!(
                build_runtime_dir_owner_snippet("box", &user, &session_env),
                "",
                "unexpected snippet for {session_env:?}"
            );
        }
    }

    #[test]
    fn derive_default_login_username_truncates_and_replaces_unsupported_characters() {
        // Longer host names are truncated to the 32 character limit.
        let derived = derive_default_login_username(&"A".repeat(40));
        assert_eq!(derived, "a".repeat(MAX_LOGIN_USERNAME_LEN));
        assert_eq!(derived.len(), MAX_LOGIN_USERNAME_LEN);

        // Uppercase is lowered, unsupported characters become '-', and a name
        // that would start with a digit or '-' gets an '_' prefix.
        assert_eq!(
            derive_default_login_username("Ünïcode User!"),
            "_-n-code-user-"
        );
        assert_eq!(derive_default_login_username("9"), "_9");
        assert_eq!(derive_default_login_username("  Dev  "), "dev");
        // '_', '-', and digits survive sanitizing unchanged.
        assert_eq!(derive_default_login_username("Demo_User-2"), "demo_user-2");
        assert_eq!(derive_default_login_username("_-keep"), "_-keep");
    }

    #[test]
    fn create_user_snippet_quotes_hostile_names_and_uid_zero() {
        let snippet = build_create_user_snippet(&NewUserSpec {
            name: "dev'x".to_string(),
            has_sudo: false,
            preferred_uid: 0,
        });
        assert!(snippet.contains("aibox-user 'dev'\\''x' 0 0"), "{snippet}");
        assert!(snippet.contains("seq 1 60"));
    }
}
