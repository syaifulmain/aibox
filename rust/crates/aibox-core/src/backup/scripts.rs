//! Backup export, export-and-wipe, and import shell script builders.

use serde_json::Value;

use crate::backup::export::{manifest_path_for, CompressionCodec};
use crate::snapshot::{wipe_environment_script, workspace_create_snippet};
use crate::util::paths::CONTAINER_WORKSPACE_PATH;
use crate::util::shell::shell_quote;

/// Encodes a value as a complete JSON string literal, quotes included. Plain
/// `printf '"%s"'` breaks the manifest for names with quotes, backslashes,
/// control characters or newlines; `serde_json` escapes all of them.
fn json_string_literal(value: &str) -> String {
    Value::String(value.to_string()).to_string()
}

/// Shell helpers that reject unsafe archive members and escaping symlinks.
///
/// Workspace tarballs are extracted with GNU tar, which already strips leading
/// `/` and `..` by default. These guards are a second layer: `-t` prints member
/// names only, so `linkname` needs a `-tv` pass. Absolute symlink and hardlink
/// targets are rejected before extraction; a relative `..` symlink target is
/// allowed here because it may still resolve inside the workspace and is
/// policed by `aibox_assert_workspace_symlinks` after extraction. Relative `..`
/// hardlink targets are always rejected because tar resolves them from the
/// extraction root.
pub fn build_archive_guard_snippet() -> &'static str {
    r#"aibox_list_archive_members() {
    case "$1" in
        *.tar.zst|*.zst) LC_ALL=C tar --use-compress-program='zstd -d' -tPf "$1" ;;
        *) LC_ALL=C tar -tPf "$1" ;;
    esac
}

aibox_list_archive_details() {
    case "$1" in
        *.tar.zst|*.zst) LC_ALL=C tar --use-compress-program='zstd -d' -tvPf "$1" ;;
        *) LC_ALL=C tar -tvPf "$1" ;;
    esac
}

aibox_assert_safe_archive() {
    local archive="$1"
    local list_file="$2"
    local detail_file="$2.details"
    if ! aibox_list_archive_members "$archive" > "$list_file"; then
        echo "Cannot read archive: $archive" >&2
        return 1
    fi
    if grep -Eq '(^/|(^|/)\.\.(/|$))' "$list_file"; then
        echo "Unsafe archive member in $archive" >&2
        return 1
    fi
    if ! aibox_list_archive_details "$archive" > "$detail_file"; then
        rm -f "$detail_file"
        echo "Cannot read archive: $archive" >&2
        return 1
    fi
    if sed -n -e 's/.* -> //p' -e 's/.* link to //p' "$detail_file" | grep -Eq '^/' \
        || sed -n 's/.* link to //p' "$detail_file" | grep -Eq '(^|/)\.\.(/|$)'; then
        rm -f "$detail_file"
        echo "Unsafe archive link target in $archive" >&2
        return 1
    fi
    rm -f "$detail_file"
}

aibox_assert_workspace_symlinks() {
    local root="$1"
    local root_canon link target resolved
    root_canon=$(cd "$root" 2>/dev/null && pwd -P) || return 1
    while IFS= read -r -d '' link; do
        target=$(readlink -- "$link") || continue
        case "$target" in
            /*)
                echo "Unsafe absolute symlink target in $link" >&2
                rm -f -- "$link"
                return 1
                ;;
        esac
        resolved=$(realpath -m -- "$(dirname -- "$link")/$target" 2>/dev/null || true)
        case "$resolved" in
            "$root_canon"|"$root_canon"/*) ;;
            *)
                echo "Unsafe symlink target in $link" >&2
                rm -f -- "$link"
                return 1
                ;;
        esac
    done < <(find "$root_canon" -type l -print0 2>/dev/null)
    return 0
}
"#
}

/// Builds the common `incus export` and optional workspace tarball steps (legacy gzip defaults).
pub fn build_export_steps(
    name: &str,
    backup_file: &str,
    workspace_path: &str,
    workspace_archive_file: &str,
) -> String {
    build_export_steps_with_options(
        name,
        backup_file,
        workspace_path,
        workspace_archive_file,
        CompressionCodec::Gzip,
        false,
    )
}

/// Builds `incus export` and optional workspace tarball steps with selectable compression (`zstd -T0`
/// or `gzip`) and optional `<backup_file>.manifest.json` SHA-256 sidecar generation.
pub fn build_export_steps_with_options(
    name: &str,
    backup_file: &str,
    workspace_path: &str,
    workspace_archive_file: &str,
    compression: CompressionCodec,
    write_manifest: bool,
) -> String {
    let q_name = shell_quote(name);
    let q_backup = shell_quote(backup_file);
    let comp_flag = compression.incus_flag();
    let strict_header = if write_manifest {
        "set -e\nset -o pipefail\n"
    } else {
        "set -e\n"
    };
    let mut script = format!(
        "{strict_header}\
         mkdir -p \"$(dirname {q_backup})\"\n\
         echo '@@STAGE:15:Exporting instance...'\n\
         incus export {q_name} {q_backup} --compression {comp_flag}\n\
         echo '@@STAGE:60:Instance archive written.'"
    );

    if !workspace_path.trim().is_empty() && !workspace_archive_file.trim().is_empty() {
        let q_ws = shell_quote(workspace_path);
        let q_ws_out = shell_quote(workspace_archive_file);
        let tar_cmd = match compression {
            CompressionCodec::Zstd => {
                format!("tar --use-compress-program='zstd -T0' -cf {q_ws_out} -C {q_ws} .")
            }
            CompressionCodec::Gzip => format!("tar -czf {q_ws_out} -C {q_ws} ."),
        };
        script.push_str(&format!(
            "\nif [ -d {q_ws} ]; then\n    \
             echo '@@STAGE:72:Archiving workspace directory...'\n    \
             {tar_cmd}\n\
             fi"
        ));
    }

    if write_manifest {
        let manifest_path = manifest_path_for(backup_file);
        let q_manifest = shell_quote(&manifest_path.to_string_lossy());
        let q_comp = shell_quote(compression.as_str());
        let q_name_json = shell_quote(&json_string_literal(name));
        let ws_block = if !workspace_path.trim().is_empty()
            && !workspace_archive_file.trim().is_empty()
        {
            let q_ws_out = shell_quote(workspace_archive_file);
            format!(
                "WS_JSON=''\n\
                 if [ -f {q_ws_out} ]; then\n    \
                 WS_SHA=$(sha256sum < {q_ws_out} | awk '{{print $1}}')\n    \
                 WS_SIZE=$(stat -c%s {q_ws_out})\n    \
                 WS_BASE=$(basename {q_ws_out})\n    \
                 WS_BASE_ESC=$(printf '%s' \"$WS_BASE\" | sed 's/\\\\/\\\\\\\\/g; s/\"/\\\\\"/g')\n    \
                 WS_JSON=$(printf ',\\n  \"workspaceArchiveFile\": \"%s\",\\n  \"workspaceArchiveSha256\": \"%s\",\\n  \"workspaceArchiveSizeBytes\": %s' \"$WS_BASE_ESC\" \"$WS_SHA\" \"$WS_SIZE\")\n\
                 fi"
            )
        } else {
            "WS_JSON=''".to_string()
        };
        // Hash through stdin: `sha256sum <file>` prefixes the digest with a
        // backslash when the filename itself needs escaping, which would write
        // an invalid digest into the manifest.
        script.push_str(&format!(
            "\necho '@@STAGE:90:Writing backup manifest and SHA-256 checksum...'\n\
             ARC_SHA=$(sha256sum < {q_backup} | awk '{{print $1}}')\n\
             ARC_SIZE=$(stat -c%s {q_backup})\n\
             ARC_BASE=$(basename {q_backup})\n\
             ARC_BASE_ESC=$(printf '%s' \"$ARC_BASE\" | sed 's/\\\\/\\\\\\\\/g; s/\"/\\\\\"/g')\n\
             CREATED_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)\n\
             {ws_block}\n\
             printf '{{\\n  \"version\": 1,\\n  \"envName\": %s,\\n  \"createdAt\": \"%s\",\\n  \"compression\": \"%s\",\\n  \"archiveFile\": \"%s\",\\n  \"archiveSha256\": \"%s\",\\n  \"archiveSizeBytes\": %s%s\\n}}\\n' {q_name_json} \"$CREATED_AT\" {q_comp} \"$ARC_BASE_ESC\" \"$ARC_SHA\" \"$ARC_SIZE\" \"$WS_JSON\" > {q_manifest}"
        ));
    }

    script
}

/// Builds the shell script for exporting an environment (and optionally its workspace).
pub fn export_environment_script(
    name: &str,
    backup_file: &str,
    workspace_path: &str,
    workspace_archive_file: &str,
) -> String {
    let mut script = build_export_steps(name, backup_file, workspace_path, workspace_archive_file);
    script.push_str("\necho '@@STAGE:100:Backup export complete.'\n");
    script
}

/// Builds the shell script for exporting an environment with explicit compression and manifest options.
pub fn export_environment_script_with_options(
    name: &str,
    backup_file: &str,
    workspace_path: &str,
    workspace_archive_file: &str,
    compression: CompressionCodec,
    write_manifest: bool,
) -> String {
    let mut script = build_export_steps_with_options(
        name,
        backup_file,
        workspace_path,
        workspace_archive_file,
        compression,
        write_manifest,
    );
    script.push_str("\necho '@@STAGE:100:Backup export complete.'\n");
    script
}

/// Builds the shell script that exports, verifies non-empty archives, and then wipes the environment.
pub fn export_and_wipe_environment_script(
    name: &str,
    backup_file: &str,
    workspace_path: &str,
    workspace_archive_file: &str,
    delete_workspace_files: bool,
    sessions_env_dir: &str,
    environment_secrets_path: &str,
) -> String {
    export_and_wipe_environment_script_with_options(&ExportAndWipeSpec {
        environment_name: name,
        backup_file,
        workspace_path,
        workspace_archive_file,
        should_delete_workspace_files: delete_workspace_files,
        sessions_env_dir,
        environment_secrets_path,
        compression: CompressionCodec::Gzip,
        should_write_manifest: false,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct ExportAndWipeSpec<'a> {
    pub environment_name: &'a str,
    pub backup_file: &'a str,
    pub workspace_path: &'a str,
    pub workspace_archive_file: &'a str,
    pub should_delete_workspace_files: bool,
    pub sessions_env_dir: &'a str,
    pub environment_secrets_path: &'a str,
    pub compression: CompressionCodec,
    pub should_write_manifest: bool,
}

/// Builds the export-and-wipe shell script with selectable compression and manifest generation.
pub fn export_and_wipe_environment_script_with_options(spec: &ExportAndWipeSpec<'_>) -> String {
    let q_backup = shell_quote(spec.backup_file);
    let mut script = build_export_steps_with_options(
        spec.environment_name,
        spec.backup_file,
        spec.workspace_path,
        spec.workspace_archive_file,
        spec.compression,
        false,
    );
    script.push_str(&format!(
        "\necho '@@STAGE:78:Verifying exported archive before wipe...'\n\
         if [ ! -s {q_backup} ]; then\n    \
         echo 'Export verification failed: instance backup archive is missing or empty; aborting wipe.' >&2\n    \
         exit 1\n\
         fi\n"
    ));
    if !spec.workspace_path.trim().is_empty() && !spec.workspace_archive_file.trim().is_empty() {
        let q_ws = shell_quote(spec.workspace_path);
        let q_ws_out = shell_quote(spec.workspace_archive_file);
        script.push_str(&format!(
            "if [ -d {q_ws} ] && [ ! -s {q_ws_out} ]; then\n    \
             echo 'Export verification failed: workspace archive is missing or empty; aborting wipe.' >&2\n    \
             exit 1\n\
             fi\n"
        ));
    }
    if spec.should_write_manifest {
        script = format!("set -o pipefail\n{script}");
        let q_name_json = shell_quote(&json_string_literal(spec.environment_name));
        let manifest_path = manifest_path_for(spec.backup_file);
        let q_manifest = shell_quote(&manifest_path.to_string_lossy());
        let q_comp = shell_quote(spec.compression.as_str());
        // See `build_export_steps_with_options`: hash through stdin so an
        // escaped filename cannot corrupt the digest.
        let ws_block = if !spec.workspace_path.trim().is_empty()
            && !spec.workspace_archive_file.trim().is_empty()
        {
            let q_ws_out = shell_quote(spec.workspace_archive_file);
            format!(
                "WS_JSON=''\n\
                 if [ -f {q_ws_out} ]; then\n    \
                 WS_SHA=$(sha256sum < {q_ws_out} | awk '{{print $1}}')\n    \
                 WS_SIZE=$(stat -c%s {q_ws_out})\n    \
                 WS_BASE=$(basename {q_ws_out})\n    \
                 WS_BASE_ESC=$(printf '%s' \"$WS_BASE\" | sed 's/\\\\/\\\\\\\\/g; s/\"/\\\\\"/g')\n    \
                 WS_JSON=$(printf ',\\n  \"workspaceArchiveFile\": \"%s\",\\n  \"workspaceArchiveSha256\": \"%s\",\\n  \"workspaceArchiveSizeBytes\": %s' \"$WS_BASE_ESC\" \"$WS_SHA\" \"$WS_SIZE\")\n\
                 fi"
            )
        } else {
            "WS_JSON=''".to_string()
        };
        script.push_str(&format!(
            "echo '@@STAGE:90:Writing backup manifest and SHA-256 checksum...'\n\
             ARC_SHA=$(sha256sum < {q_backup} | awk '{{print $1}}')\n\
             ARC_SIZE=$(stat -c%s {q_backup})\n\
             ARC_BASE=$(basename {q_backup})\n\
             ARC_BASE_ESC=$(printf '%s' \"$ARC_BASE\" | sed 's/\\\\/\\\\\\\\/g; s/\"/\\\\\"/g')\n\
             CREATED_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)\n\
             {ws_block}\n\
             printf '{{\\n  \"version\": 1,\\n  \"envName\": %s,\\n  \"createdAt\": \"%s\",\\n  \"compression\": \"%s\",\\n  \"archiveFile\": \"%s\",\\n  \"archiveSha256\": \"%s\",\\n  \"archiveSizeBytes\": %s%s\\n}}\\n' {q_name_json} \"$CREATED_AT\" {q_comp} \"$ARC_BASE_ESC\" \"$ARC_SHA\" \"$ARC_SIZE\" \"$WS_JSON\" > {q_manifest}\n"
        ));
    }
    script.push_str(&wipe_environment_script(
        spec.environment_name,
        spec.workspace_path,
        spec.should_delete_workspace_files,
        spec.sessions_env_dir,
        spec.environment_secrets_path,
    ));
    script
}

/// Builds the shell script for importing an environment backup archive and optional workspace tarball.
pub fn import_environment_script(
    backup_file: &str,
    target_name: &str,
    workspace_path: &str,
    workspace_archive_file: &str,
) -> String {
    import_environment_script_with_options(
        backup_file,
        target_name,
        workspace_path,
        workspace_archive_file,
        false,
    )
}

/// Builds the shell script for importing an environment backup archive, supporting `.tar.zst`
/// and `.tar.gz` and optional shell-level manifest SHA-256 verification.
pub fn import_environment_script_with_options(
    backup_file: &str,
    target_name: &str,
    workspace_path: &str,
    workspace_archive_file: &str,
    verify_manifest: bool,
) -> String {
    let q_backup = shell_quote(backup_file);
    let q_name = shell_quote(target_name);
    let q_ws = shell_quote(workspace_path);
    let ws_create = workspace_create_snippet(workspace_path);
    let q_container_ws = shell_quote(CONTAINER_WORKSPACE_PATH);

    let mut script = String::from(if verify_manifest {
        "set -e\nset -o pipefail\n"
    } else {
        "set -e\n"
    });
    if verify_manifest {
        // Hashing through stdin keeps the digest independent of how coreutils
        // quotes the printed filename.
        let q_manifest = shell_quote(&manifest_path_for(backup_file).to_string_lossy());
        let ws_verify = if !workspace_archive_file.trim().is_empty() {
            let q_ws_arc = shell_quote(workspace_archive_file);
            format!(
                "    EXP_WS_SHA=$(sed -n 's/.*\"workspaceArchiveSha256\"[[:space:]]*:[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p' {q_manifest} | head -n1)\n    \
                 if [ -z \"$EXP_WS_SHA\" ]; then\n        \
                 echo 'Backup manifest is missing workspaceArchiveSha256.' >&2\n        \
                 exit 1\n    \
                 fi\n    \
                 ACT_WS_SHA=$(sha256sum < {q_ws_arc} | awk '{{print $1}}')\n    \
                 if [ \"$EXP_WS_SHA\" != \"$ACT_WS_SHA\" ]; then\n        \
                 echo \"Workspace archive checksum mismatch: expected $EXP_WS_SHA, got $ACT_WS_SHA\" >&2\n        \
                 exit 1\n    \
                 fi\n"
            )
        } else {
            String::new()
        };
        script.push_str(&format!(
            "if [ -f {q_manifest} ]; then\n    \
             echo '@@STAGE:10:Verifying backup archive checksum...'\n    \
             EXP_SHA=$(sed -n 's/.*\"archiveSha256\"[[:space:]]*:[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p' {q_manifest} | head -n1)\n    \
             if [ -z \"$EXP_SHA\" ]; then\n        \
             echo 'Backup manifest is corrupt or missing archiveSha256.' >&2\n        \
             exit 1\n    \
             fi\n    \
             ACT_SHA=$(sha256sum < {q_backup} | awk '{{print $1}}')\n    \
             if [ \"$EXP_SHA\" != \"$ACT_SHA\" ]; then\n        \
             echo \"Backup archive checksum mismatch: expected $EXP_SHA, got $ACT_SHA\" >&2\n        \
             exit 1\n    \
             fi\n\
             {ws_verify}\
             fi\n"
        ));
    }

    let q_stage_import = shell_quote(&format!("@@STAGE:35:Importing archive as {target_name}..."));
    script.push_str(&format!(
        "echo '@@STAGE:15:Preparing target workspace...'\n\
         {ws_create}\n\
         if command -v setfacl >/dev/null 2>&1; then\n    \
         ACL_USER=\"${{SUDO_USER:-${{USER:-$(id -un)}}}}\"\n    \
         setfacl -R -m \"u:${{ACL_USER}}:rwx\" -m \"m::rwx\" -d -m \"u:${{ACL_USER}}:rwx\" -d -m \"m::rwx\" {q_ws} 2>/dev/null || true\n\
         fi\n\
         echo {q_stage_import}\n\
         incus import {q_backup} {q_name}\n\
         incus config unset {q_name} user.aibox.template >/dev/null 2>&1 || true\n\
         incus config set {q_name} user.aibox.workspace={q_ws} >/dev/null 2>&1 || true\n\
         incus config device set {q_name} workspace source={q_ws} path={q_container_ws} >/dev/null 2>&1 || \
         incus config device add {q_name} workspace disk source={q_ws} path={q_container_ws} >/dev/null 2>&1 || true"
    ));

    if !workspace_archive_file.trim().is_empty() {
        let q_ws_arc = shell_quote(workspace_archive_file);
        let extract_cmd = if workspace_archive_file.ends_with(".tar.zst") {
            format!("tar --use-compress-program='zstd -d' -xf {q_ws_arc} -C {q_ws}")
        } else {
            format!("tar -xzf {q_ws_arc} -C {q_ws}")
        };
        // Instance archives are extracted by Incus, but the workspace tarball is
        // opened here, so it must be validated before tar touches it.
        script.push_str(&format!("\n{}", build_archive_guard_snippet()));
        script.push_str(&format!(
            "if [ -f {q_ws_arc} ]; then\n    \
             echo '@@STAGE:82:Extracting workspace archive...'\n    \
             AIBOX_WS_LIST=$(mktemp)\n    \
             if ! aibox_assert_safe_archive {q_ws_arc} \"$AIBOX_WS_LIST\"; then\n        \
             rm -f \"$AIBOX_WS_LIST\"\n        \
             exit 1\n    \
             fi\n    \
             rm -f \"$AIBOX_WS_LIST\"\n    \
             {extract_cmd}\n    \
             aibox_assert_workspace_symlinks {q_ws} || exit 1\n\
             fi"
        ));
    }

    script.push_str("\necho '@@STAGE:100:Environment import complete.'\n");
    script
}
