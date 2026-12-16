//! Small, readable shell script templates and rendering helpers for provisioning.

/// Replaces `{{KEY}}` placeholders in `template` with the provided values.
pub(crate) fn render_template(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (key, val) in vars {
        let placeholder = format!("{{{{{key}}}}}");
        out = out.replace(&placeholder, val);
    }
    out
}

/// Generates a structured reverse-order rollback function and EXIT trap for `target_var` (`NAME` or `DST`).
pub(crate) fn build_rollback_trap_snippet(target_var: &str) -> String {
    render_template(
        r#"AIBOX_DONE=0
ROLLBACK_WS=0
ROLLBACK_INSTANCE=0

aibox_rollback() {
    local rc="$1"
    set +e
    trap - EXIT
    echo "[rollback] Provisioning failed (exit $rc); cleaning up completed steps..." >&2
    if [ "${ROLLBACK_INSTANCE:-0}" = "1" ]; then
        incus delete "${{TARGET_VAR}}" --force >/dev/null 2>&1 || true
        incus network acl delete "aibox-${{TARGET_VAR}}" >/dev/null 2>&1 || true
        incus network acl delete "aibox-log-${{TARGET_VAR}}" >/dev/null 2>&1 || true
        echo "[rollback] Removed instance and network ACLs for '${{TARGET_VAR}}'." >&2
    fi
    if [ "${ROLLBACK_WS:-0}" = "1" ] && [ -e "$WORKSPACE" ]; then
        if command -v btrfs >/dev/null 2>&1 && [[ "$(stat -f -c %T "$WORKSPACE" 2>/dev/null || true)" == "btrfs" ]] && [[ "$(stat -c %i "$WORKSPACE" 2>/dev/null || true)" == "256" ]]; then
            btrfs property set -ts "$WORKSPACE" ro false >/dev/null 2>&1 || true
            btrfs subvolume delete "$WORKSPACE" >/dev/null 2>&1 || rm -rf "$WORKSPACE" >/dev/null 2>&1 || true
        else
            rm -rf "$WORKSPACE" >/dev/null 2>&1 || true
        fi
        echo "[rollback] Removed workspace '$WORKSPACE'." >&2
    fi
    if [ -n "${ROOT_DIR:-}" ]; then
        rmdir "$ROOT_DIR" >/dev/null 2>&1 || true
        rmdir "$(dirname "$ROOT_DIR")" >/dev/null 2>&1 || true
    fi
    exit "$rc"
}
trap 'rc=$?; if [ "$rc" -ne 0 ] && [ "${AIBOX_DONE:-0}" != "1" ]; then aibox_rollback "$rc"; fi' EXIT"#,
        &[("TARGET_VAR", target_var)],
    )
}

pub(crate) const CREATE_SCRIPT_TEMPLATE: &str = r#"
set -euo pipefail
NAME={{NAME}}
LOCAL_ALIAS={{LOCAL_ALIAS}}
REMOTE_IMAGE={{REMOTE_IMAGE}}
WORKSPACE={{WORKSPACE}}
WS_PATH={{WS_PATH}}
CACHE={{CACHE}}
CACHE_ROOT={{CACHE_ROOT}}
PROFILE_ARGS=({{PROFILE_ARGS}})
QUOTA_ARGS=({{QUOTA_ARGS}})
X11={{X11}}

{{ROLLBACK_TRAP}}

echo "@@STAGE:8:Step 1/4 — Preparing shared workspace directory..."
if [ ! -e "$WORKSPACE" ]; then
    WS_EXISTED=0
else
    WS_EXISTED=1
fi
{{WORKSPACE_CREATE}}
{{ROOT_DIR_SETUP}}
if [ "$WS_EXISTED" = "0" ] && [ -e "$WORKSPACE" ]; then
    ROLLBACK_WS=1
fi
if command -v setfacl >/dev/null 2>&1; then
    ACL_USER="${SUDO_USER:-${USER:-$(id -un)}}"
    setfacl -R -m "u:${ACL_USER}:rwx" -m "m::rwx" -d -m "u:${ACL_USER}:rwx" -d -m "m::rwx" "$WORKSPACE" 2>/dev/null || true
fi

if incus image info "$LOCAL_ALIAS" >/dev/null 2>&1; then
    echo "@@STAGE:60:Step 2/4 — Using cached OS image ($LOCAL_ALIAS)..."
    SOURCE_IMAGE="$LOCAL_ALIAS"
elif [ -s "$CACHE" ] && [ -s "$CACHE_ROOT" ]; then
    echo "@@STAGE:30:Step 2/4 — Importing OS image from OS storage..."
    incus image import "$CACHE" "$CACHE_ROOT" --alias "$LOCAL_ALIAS"
    SOURCE_IMAGE="$LOCAL_ALIAS"
else
    echo "@@STAGE:12:Step 2/4 — Downloading OS image ($REMOTE_IMAGE)..."
    script -q -e -c "incus image copy \"$REMOTE_IMAGE\" local: --alias \"$LOCAL_ALIAS\" --auto-update" /dev/null
    SOURCE_IMAGE="$LOCAL_ALIAS"
fi

echo "@@STAGE:72:Step 3/4 — Launching isolated OS container & applying quotas..."
# `-s` makes Incus add an instance-level root disk when no profile defines one,
# otherwise `-d root,...` fails with "Device not found in profile devices".
# A failed launch can still leave a created (but not started) instance behind,
# e.g. when /dev/kvm, storage, or a quota is rejected after create. Record
# whether the name was already taken so rollback only removes our own instance.
INSTANCE_EXISTED=0
if incus info "$NAME" >/dev/null 2>&1; then
    INSTANCE_EXISTED=1
fi
if ! script -q -e -c "incus launch \"$SOURCE_IMAGE\" \"$NAME\" -s {{STORAGE_POOL}} ${PROFILE_ARGS[*]} ${QUOTA_ARGS[*]}" /dev/null; then
    if [ "$INSTANCE_EXISTED" = "0" ] && incus info "$NAME" >/dev/null 2>&1; then
        ROLLBACK_INSTANCE=1
    fi
    exit 1
fi
ROLLBACK_INSTANCE=1

echo "@@STAGE:86:Step 4/4 — Mounting $WS_PATH & waiting for network IP..."
sleep 1

if ! incus config device add "$NAME" workspace disk source="$WORKSPACE" path="$WS_PATH" shift=true >/dev/null 2>&1; then
    incus config device add "$NAME" workspace disk source="$WORKSPACE" path="$WS_PATH" >/dev/null
fi
{{LAYOUT_SETUP}}

{{X11_BLOCK}}
{{DESKTOP_SETUP}}
incus exec "$NAME" -- sh -c '
    mkdir -p "$1" && chmod 777 "$1" || true
    if [ -f /etc/dhcpcd.conf ] && ! grep -q "^noarp" /etc/dhcpcd.conf; then
        echo "noarp" >> /etc/dhcpcd.conf
        pkill -HUP dhcpcd 2>/dev/null || udhcpc -i eth0 -n -q 2>/dev/null || true
    fi
' aibox "$WS_PATH" >/dev/null 2>&1 || true

for _ in 1 2 3 4 5; do
    if incus list "$NAME" -f csv -c 4 | grep -q "[0-9]"; then
        break
    fi
    sleep 1
done

{{CAPTURE_SETUP}}{{USER_SETUP}}{{ROOT_HOME_BOOTSTRAP}}AIBOX_DONE=1
echo "@@STAGE:100:Environment ready!"
"#;

pub(crate) const CLONE_SCRIPT_TEMPLATE: &str = r#"
set -euo pipefail
SRC={{SRC}}
DST={{DST}}
WORKSPACE={{WORKSPACE}}
SRC_WORKSPACE={{SRC_WORKSPACE}}
WS_PATH={{WS_PATH}}

{{ROLLBACK_TRAP}}

echo "@@STAGE:12:Step 1/3 — Preparing fresh workspace directory..."
if [ ! -e "$WORKSPACE" ]; then
    WS_EXISTED=0
else
    WS_EXISTED=1
fi
# The `home` layout keeps the clone at `<env>/home`, so its parent does not
# exist on a fresh clone. Create it first: otherwise the btrfs probe below
# fails and the clone silently starts with an empty home instead of the
# template's shell setup.
mkdir -p "$(dirname "$WORKSPACE")"
if [ -n "$SRC_WORKSPACE" ] && [ -e "$SRC_WORKSPACE" ] && [ ! -e "$WORKSPACE" ] \
    && command -v btrfs >/dev/null 2>&1 \
    && [[ "$(stat -f -c %T "$SRC_WORKSPACE" 2>/dev/null || true)" == "btrfs" ]] \
    && [[ "$(stat -c %i "$SRC_WORKSPACE" 2>/dev/null || true)" == "256" ]] \
    && [[ "$(stat -f -c %T "$(dirname "$WORKSPACE")" 2>/dev/null || true)" == "btrfs" ]]; then
    btrfs subvolume snapshot "$SRC_WORKSPACE" "$WORKSPACE" >/dev/null
else
    {{WORKSPACE_CREATE}}
fi
if [ "$WS_EXISTED" = "0" ] && [ -e "$WORKSPACE" ]; then
    ROLLBACK_WS=1
fi
{{ROOT_DIR_SETUP}}
if command -v setfacl >/dev/null 2>&1; then
    ACL_USER="${SUDO_USER:-${USER:-$(id -un)}}"
    setfacl -R -m "u:${ACL_USER}:rwx" -m "m::rwx" -d -m "u:${ACL_USER}:rwx" -d -m "m::rwx" "$WORKSPACE" 2>/dev/null || true
fi

echo "@@STAGE:35:Step 2/3 — Cloning environment with Btrfs copy-on-write..."
script -q -e -c "incus copy \"$SRC\" \"$DST\" --instance-only --stateless" /dev/null
ROLLBACK_INSTANCE=1

# A template's non-root login user is part of the contract. `incus copy`
# normally carries user.aibox.*, but set them explicitly so a clone always
# matches the template even if the copy source was still settling.
SRC_USER=$(incus config get "$SRC" user.aibox.user 2>/dev/null || true)
if [ -n "$SRC_USER" ]; then
    SRC_UID=$(incus config get "$SRC" user.aibox.uid 2>/dev/null || true)
    SRC_GID=$(incus config get "$SRC" user.aibox.gid 2>/dev/null || true)
    if [ -n "$SRC_UID" ]; then
        incus config set "$DST" "user.aibox.user=$SRC_USER" "user.aibox.uid=$SRC_UID" "user.aibox.gid=${SRC_GID:-$SRC_UID}" >/dev/null
    fi
fi

echo "@@STAGE:70:Step 3/3 — Configuring isolated workspace & limits..."
incus config unset "$DST" user.aibox.template >/dev/null 2>&1 || true
incus config device remove "$DST" workspace >/dev/null 2>&1 || true
if ! incus config device add "$DST" workspace disk source="$WORKSPACE" path="$WS_PATH" shift=true >/dev/null 2>&1; then
    incus config device add "$DST" workspace disk source="$WORKSPACE" path="$WS_PATH" >/dev/null
fi
{{QUOTA_LINES}}
{{NET_SNIPPET}}
{{START_SNIPPET}}
AIBOX_DONE=1
echo "@@STAGE:100:Clone ready!"
"#;

pub(crate) const PREFETCH_IMAGE_TEMPLATE: &str = r#"
set -euo pipefail
LOCAL_ALIAS={{LOCAL_ALIAS}}
REMOTE_IMAGE={{REMOTE_IMAGE}}
CACHE={{CACHE}}
CACHE_ROOT={{CACHE_ROOT}}

mkdir -p "$(dirname "$CACHE")"
if incus image info "$LOCAL_ALIAS" >/dev/null 2>&1; then
    exit 0
elif [ -s "$CACHE" ] && [ -s "$CACHE_ROOT" ]; then
    incus image import "$CACHE" "$CACHE_ROOT" --alias "$LOCAL_ALIAS" >/dev/null 2>&1 || true
    exit 0
fi

incus image copy "$REMOTE_IMAGE" local: --alias "$LOCAL_ALIAS" --auto-update >/dev/null 2>&1 || exit 0
if [ ! -s "$CACHE" ] || [ ! -s "$CACHE_ROOT" ]; then
    rm -f "$CACHE" "$CACHE_ROOT"
    incus image export "$LOCAL_ALIAS" "$CACHE" >/dev/null 2>&1 || true
fi
"#;
