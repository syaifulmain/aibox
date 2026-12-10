use std::path::Path;

use crate::config::defaults::OsEntry;
use crate::provision::templates::{render_template, PREFETCH_IMAGE_TEMPLATE};
use crate::provision::{
    is_host_swap_value, is_valid_size_spec, swap_config_value, validate_limits,
    validate_swap_limit, ProvisionError, ResourceQuotasSpec, MAX_CPU_CORES, MIN_CPU_CORES,
};
use crate::util::paths::cache_base_path;
use crate::util::shell::shell_quote;
use crate::util::size::parse_size_bytes;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateResourcesPlan {
    pub title: String,
    pub script: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsImageTaskPlan {
    pub title: String,
    pub script: String,
}

#[derive(Debug, Clone, Copy)]
pub struct UpdateResourcesRequest<'a> {
    pub environment_name: &'a str,
    pub is_busy: bool,
    pub quotas: ResourceQuotasSpec<'a>,
    pub has_existing_environment: bool,
    pub used_bytes: i64,
    pub disk_usage_label: &'a str,
    pub is_vm: bool,
}

pub fn build_update_resources_script(
    environment_name: &str,
    quotas: &ResourceQuotasSpec<'_>,
    is_vm: bool,
) -> String {
    let quoted_name = shell_quote(environment_name);
    let mut lines = Vec::new();
    lines.push("set -euo pipefail".to_string());
    lines.push("echo '@@STAGE:25:Updating CPU and memory quotas...'".to_string());
    if quotas.cpu_cores > 0 {
        lines.push(format!(
            "incus config set {quoted_name} limits.cpu={}",
            shell_quote(&quotas.cpu_cores.to_string())
        ));
    }
    let trimmed_ram = quotas.ram_limit_spec.trim();
    if !trimmed_ram.is_empty() {
        lines.push(format!(
            "incus config set {quoted_name} limits.memory={}",
            shell_quote(trimmed_ram)
        ));
    }

    if !is_vm {
        let clean_process_limit = quotas.process_limit.trim();
        if clean_process_limit.is_empty() || clean_process_limit.eq_ignore_ascii_case("unlimited") {
            lines.push(format!(
                "incus config unset {quoted_name} limits.processes >/dev/null 2>&1 || true"
            ));
        } else {
            lines.push(format!(
                "incus config set {quoted_name} limits.processes={}",
                shell_quote(clean_process_limit)
            ));
        }

        let clean_swap_limit = quotas.swap_limit.trim();
        if !clean_swap_limit.is_empty() {
            if is_host_swap_value(clean_swap_limit) {
                lines.push(format!(
                    "incus config unset {quoted_name} limits.memory.swap >/dev/null 2>&1 || true"
                ));
            } else if let Some(swap_value) = swap_config_value(clean_swap_limit) {
                lines.push(format!(
                    "incus config set {quoted_name} limits.memory.swap={}",
                    shell_quote(&swap_value)
                ));
            }
        }
    }

    lines.push("echo '@@STAGE:65:Updating root disk quota and I/O limits...'".to_string());
    let trimmed_disk = quotas.disk_quota_spec.trim();
    if !trimmed_disk.is_empty() {
        let quoted_disk = shell_quote(trimmed_disk);
        lines.push(format!(
            "incus config device set {quoted_name} root size={quoted_disk} >/dev/null 2>&1 || incus config device override {quoted_name} root size={quoted_disk}"
        ));
    }

    let clean_io_limit = quotas.io_limit.trim();
    if clean_io_limit.is_empty() || clean_io_limit.eq_ignore_ascii_case("unlimited") {
        lines.push(format!(
            "incus config device unset {quoted_name} root limits.read >/dev/null 2>&1 || true"
        ));
        lines.push(format!(
            "incus config device unset {quoted_name} root limits.write >/dev/null 2>&1 || true"
        ));
    } else {
        let quoted_io = shell_quote(clean_io_limit);
        lines.push(format!(
            "incus config device set {quoted_name} root limits.read={quoted_io} limits.write={quoted_io} >/dev/null 2>&1 || incus config device override {quoted_name} root limits.read={quoted_io} limits.write={quoted_io}"
        ));
    }

    lines.push("echo '@@STAGE:100:Quotas updated.'".to_string());
    lines.join("\n")
}

pub fn prepare_update_resources(
    request: &UpdateResourcesRequest<'_>,
) -> Result<UpdateResourcesPlan, ProvisionError> {
    if request.environment_name.is_empty() {
        return Err(ProvisionError::EmptySelection);
    }
    if request.is_busy {
        return Err(ProvisionError::Busy);
    }
    if !(MIN_CPU_CORES..=MAX_CPU_CORES).contains(&request.quotas.cpu_cores) {
        return Err(ProvisionError::InvalidCpuCores);
    }
    if !is_valid_size_spec(request.quotas.ram_limit_spec) {
        return Err(ProvisionError::InvalidRamLimit);
    }
    if !is_valid_size_spec(request.quotas.disk_quota_spec) {
        return Err(ProvisionError::InvalidDiskQuota);
    }

    let (clean_process_limit, clean_io_limit) =
        validate_limits(request.quotas.process_limit, request.quotas.io_limit)?;
    validate_swap_limit(request.quotas.swap_limit)?;

    if !request.has_existing_environment {
        return Err(ProvisionError::NotFound(
            request.environment_name.to_string(),
        ));
    }

    let trimmed_disk = request.quotas.disk_quota_spec.trim();
    let target_bytes = parse_size_bytes(trimmed_disk);
    if request.used_bytes > 0 && target_bytes > 0 && target_bytes < request.used_bytes {
        return Err(ProvisionError::DiskShrinkBelowUsage {
            target: trimmed_disk.to_string(),
            current: request.disk_usage_label.to_string(),
        });
    }

    Ok(UpdateResourcesPlan {
        title: format!(
            "Updating resource quotas for '{}'",
            request.environment_name
        ),
        script: build_update_resources_script(
            request.environment_name,
            &ResourceQuotasSpec {
                cpu_cores: request.quotas.cpu_cores,
                ram_limit_spec: request.quotas.ram_limit_spec,
                disk_quota_spec: request.quotas.disk_quota_spec,
                process_limit: &clean_process_limit,
                io_limit: &clean_io_limit,
                swap_limit: request.quotas.swap_limit,
            },
            request.is_vm,
        ),
    })
}

pub fn build_download_os_image_script(os_id: &str, alias: &str, cache_base: &str) -> String {
    let local_alias = format!("aibox-{os_id}");
    let remote_image = format!("images:{alias}");
    let cache_root = format!("{cache_base}.root");
    let quoted_download_message = shell_quote(&format!(
        "@@STAGE:5:Downloading {os_id} from the official image server..."
    ));
    format!(
        "\nset -euo pipefail\nLOCAL_ALIAS={}\nREMOTE_IMAGE={}\nCACHE={}\nCACHE_ROOT={}\n\nmkdir -p \"$(dirname \"$CACHE\")\"\nif incus image info \"$LOCAL_ALIAS\" >/dev/null 2>&1; then\n    echo \"@@STAGE:45:OS image is already in the local Incus store...\"\nelif [ -s \"$CACHE\" ] && [ -s \"$CACHE_ROOT\" ]; then\n    echo \"@@STAGE:35:Importing OS image from OS storage...\"\n    incus image import \"$CACHE\" \"$CACHE_ROOT\" --alias \"$LOCAL_ALIAS\"\nelse\n    echo {quoted_download_message}\n    script -q -e -c \"incus image copy \\\"$REMOTE_IMAGE\\\" local: --alias \\\"$LOCAL_ALIAS\\\" --auto-update\" /dev/null\nfi\n\nif [ ! -s \"$CACHE\" ] || [ ! -s \"$CACHE_ROOT\" ]; then\n    echo \"@@STAGE:85:Saving OS image to OS storage...\"\n    rm -f \"$CACHE\" \"$CACHE_ROOT\"\n    incus image export \"$LOCAL_ALIAS\" \"$CACHE\" >/dev/null\nfi\necho \"@@STAGE:100:Download complete!\"\n",
        shell_quote(&local_alias),
        shell_quote(&remote_image),
        shell_quote(cache_base),
        shell_quote(&cache_root),
    )
}

pub fn prepare_download_os_image(
    os_id: &str,
    os_catalog: &[OsEntry],
    os_storage_path: &str,
    is_task_locked: bool,
) -> Result<(String, OsImageTaskPlan), String> {
    if is_task_locked {
        return Err("Another AIBox task is currently running.".to_string());
    }
    let entry = os_catalog
        .iter()
        .find(|entry| entry.id == os_id)
        .ok_or_else(|| format!("Unknown OS catalog entry: {os_id}"))?;
    let cache_base = cache_base_path(os_storage_path, &entry.id);
    Ok((
        entry.id.clone(),
        OsImageTaskPlan {
            title: format!("Downloading OS image '{}'", entry.id),
            script: build_download_os_image_script(&entry.id, &entry.alias, &cache_base),
        },
    ))
}

pub fn build_remove_os_image_script(os_id: &str, cache_base: &str) -> String {
    let local_alias = format!("aibox-{os_id}");
    let cache_root = format!("{cache_base}.root");
    let quoted_alias = shell_quote(&local_alias);
    format!(
        "set -euo pipefail\n\
         echo '@@STAGE:50:Removing image cache...'\n\
         if incus image info {quoted_alias} >/dev/null 2>&1; then incus image delete {quoted_alias}; fi\n\
         rm -f {} {}\n\
         echo '@@STAGE:100:Removed.'",
        shell_quote(cache_base),
        shell_quote(&cache_root),
    )
}

pub fn prepare_remove_os_image(os_id: &str, os_storage_path: &str) -> OsImageTaskPlan {
    let cache_base = cache_base_path(os_storage_path, os_id);
    OsImageTaskPlan {
        title: format!("Removing cached OS image '{os_id}'"),
        script: build_remove_os_image_script(os_id, &cache_base),
    }
}

/// Builds a quiet, idempotent background plan to pre-fetch an OS image into Incus and OS storage.
pub fn build_prefetch_os_image_plan(os_id: &str, alias: &str, cache_base: &str) -> OsImageTaskPlan {
    let local_alias = format!("aibox-{os_id}");
    let remote_image = format!("images:{alias}");
    let cache_root = format!("{cache_base}.root");
    let script = render_template(
        PREFETCH_IMAGE_TEMPLATE,
        &[
            ("LOCAL_ALIAS", &shell_quote(&local_alias)),
            ("REMOTE_IMAGE", &shell_quote(&remote_image)),
            ("CACHE", &shell_quote(cache_base)),
            ("CACHE_ROOT", &shell_quote(&cache_root)),
        ],
    );
    OsImageTaskPlan {
        title: format!("Pre-fetching OS image '{os_id}'"),
        script,
    }
}

pub fn is_os_image_cached_on_disk(os_storage_path: &str, os_id: &str) -> bool {
    let cache_base = cache_base_path(os_storage_path, os_id);
    Path::new(&cache_base).exists() && Path::new(&format!("{cache_base}.root")).exists()
}

/// Validates and builds a background pre-fetch plan when an OS catalog entry is selected.
/// Returns `Ok(None)` if the image is already cached locally.
pub fn prepare_prefetch_os_image(
    os_id: &str,
    os_catalog: &[OsEntry],
    os_storage_path: &str,
    is_cached: bool,
) -> Result<Option<OsImageTaskPlan>, ProvisionError> {
    let clean_id = os_id.trim();
    if clean_id.is_empty() {
        return Err(ProvisionError::EmptySelection);
    }
    let entry = os_catalog
        .iter()
        .find(|entry| entry.id == clean_id)
        .ok_or_else(|| ProvisionError::UnknownOsEntry(clean_id.to_string()))?;
    if is_cached {
        return Ok(None);
    }
    let cache_base = cache_base_path(os_storage_path, &entry.id);
    Ok(Some(build_prefetch_os_image_plan(
        &entry.id,
        &entry.alias,
        &cache_base,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn live_resource_editing_and_shrink_guard_match_qt_test() {
        assert_eq!(parse_size_bytes("10GiB"), 10_737_418_240);
        assert_eq!(parse_size_bytes("512MiB"), 536_870_912);

        let ct_update = build_update_resources_script(
            "box1",
            &ResourceQuotasSpec {
                cpu_cores: 6,
                ram_limit_spec: "12GiB",
                disk_quota_spec: "80GiB",
                process_limit: "2048",
                io_limit: "200MB",
                swap_limit: "4GiB",
            },
            false,
        );
        assert!(ct_update.contains("limits.cpu='6'"));
        assert!(ct_update.contains("limits.memory='12GiB'"));
        assert!(ct_update.contains("limits.processes='2048'"));
        assert!(ct_update.contains("limits.memory.swap='4GiB'"));
        assert!(ct_update.contains("root size='80GiB'"));
        assert!(ct_update.contains("limits.read='200MB' limits.write='200MB'"));

        let vm_update = build_update_resources_script(
            "vm1",
            &ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "8GiB",
                disk_quota_spec: "60GiB",
                process_limit: "2048",
                io_limit: "Unlimited",
                swap_limit: "4GiB",
            },
            true,
        );
        assert!(!vm_update.contains("limits.processes"));
        assert!(!vm_update.contains("limits.memory.swap"));
        assert!(vm_update.contains("device unset 'vm1' root limits.read"));

        let shrink_reset = build_update_resources_script(
            "box1",
            &ResourceQuotasSpec {
                cpu_cores: 2,
                ram_limit_spec: "4GiB",
                disk_quota_spec: "20GiB",
                process_limit: "Unlimited",
                io_limit: "",
                swap_limit: "Host",
            },
            false,
        );
        assert!(shrink_reset.contains("config unset 'box1' limits.processes"));
        assert!(shrink_reset.contains("config unset 'box1' limits.memory.swap"));

        let shrink_err = prepare_update_resources(&UpdateResourcesRequest {
            environment_name: "box1",
            is_busy: false,
            quotas: ResourceQuotasSpec {
                cpu_cores: 2,
                ram_limit_spec: "4GiB",
                disk_quota_spec: "10GiB",
                process_limit: "Unlimited",
                io_limit: "",
                swap_limit: "",
            },
            has_existing_environment: true,
            used_bytes: 20 * 1024 * 1024 * 1024,
            disk_usage_label: "20.0 GiB",
            is_vm: false,
        })
        .unwrap_err();
        assert_eq!(
            shrink_err.to_string(),
            "Cannot shrink disk quota (10GiB) below current usage (20.0 GiB)."
        );

        assert_eq!(
            prepare_update_resources(&UpdateResourcesRequest {
                environment_name: "box1",
                is_busy: false,
                quotas: ResourceQuotasSpec {
                    cpu_cores: 2,
                    ram_limit_spec: "4GiB",
                    disk_quota_spec: "20GiB",
                    process_limit: "Unlimited",
                    io_limit: "",
                    swap_limit: "bogus",
                },
                has_existing_environment: true,
                used_bytes: 0,
                disk_usage_label: "",
                is_vm: false,
            })
            .unwrap_err(),
            ProvisionError::InvalidSwapLimit
        );

        let update_base = UpdateResourcesRequest {
            environment_name: "box1",
            is_busy: false,
            quotas: ResourceQuotasSpec {
                cpu_cores: 2,
                ram_limit_spec: "4GiB",
                disk_quota_spec: "20GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            has_existing_environment: true,
            used_bytes: 0,
            disk_usage_label: "1.0 GiB",
            is_vm: false,
        };
        for spec in ["0GiB", "-1GiB", "20G", "99999999999999999999GiB"] {
            assert_eq!(
                prepare_update_resources(&UpdateResourcesRequest {
                    quotas: ResourceQuotasSpec {
                        disk_quota_spec: spec,
                        ..update_base.quotas
                    },
                    ..update_base
                })
                .unwrap_err(),
                ProvisionError::InvalidDiskQuota,
                "disk quota {spec:?} must be rejected"
            );
            assert_eq!(
                prepare_update_resources(&UpdateResourcesRequest {
                    quotas: ResourceQuotasSpec {
                        ram_limit_spec: spec,
                        ..update_base.quotas
                    },
                    ..update_base
                })
                .unwrap_err(),
                ProvisionError::InvalidRamLimit,
                "RAM limit {spec:?} must be rejected"
            );
        }
    }

    #[test]
    fn prefetch_os_image_validates_and_skips_when_cached() {
        let catalog = vec![OsEntry {
            id: "archlinux".into(),
            alias: "archlinux".into(),
            name: "Arch Linux".into(),
            badge: "Rolling".into(),
            description: "Arch".into(),
            hidden: false,
        }];

        assert_eq!(
            prepare_prefetch_os_image("", &catalog, "/tmp/os", false).unwrap_err(),
            ProvisionError::EmptySelection
        );
        assert_eq!(
            prepare_prefetch_os_image("unknown", &catalog, "/tmp/os", false).unwrap_err(),
            ProvisionError::UnknownOsEntry("unknown".into())
        );
        assert!(
            prepare_prefetch_os_image("archlinux", &catalog, "/tmp/os", true)
                .unwrap()
                .is_none()
        );

        let plan = prepare_prefetch_os_image("archlinux", &catalog, "/tmp/os", false)
            .unwrap()
            .expect("expected prefetch plan");
        assert!(plan.title.contains("archlinux"));
        assert!(plan.script.contains("incus image copy"));
        assert!(plan.script.contains("incus image export"));
    }

    fn valid_request<'a>(name: &'a str, cpu_cores: i32) -> UpdateResourcesRequest<'a> {
        UpdateResourcesRequest {
            environment_name: name,
            is_busy: false,
            quotas: ResourceQuotasSpec {
                cpu_cores,
                ram_limit_spec: "4GiB",
                disk_quota_spec: "20GiB",
                process_limit: "1024",
                io_limit: "100MB",
                swap_limit: "Off",
            },
            has_existing_environment: true,
            used_bytes: 0,
            disk_usage_label: "",
            is_vm: false,
        }
    }

    #[test]
    fn resource_validation_rejects_every_invalid_quotas_combination() {
        assert_eq!(
            prepare_update_resources(&valid_request("", 2)).unwrap_err(),
            ProvisionError::EmptySelection
        );
        let busy = UpdateResourcesRequest {
            is_busy: true,
            ..valid_request("box", 2)
        };
        assert_eq!(
            prepare_update_resources(&busy).unwrap_err(),
            ProvisionError::Busy
        );
        for cpu in [0, -1, MAX_CPU_CORES + 1] {
            assert_eq!(
                prepare_update_resources(&valid_request("box", cpu)).unwrap_err(),
                ProvisionError::InvalidCpuCores,
                "CPU count {cpu} must be rejected"
            );
        }
        for invalid in ["0GiB", "-1GiB", "99999999999999999999GiB", "4"] {
            let mut bad_ram = valid_request("box", 2);
            bad_ram.quotas.ram_limit_spec = invalid;
            assert_eq!(
                prepare_update_resources(&bad_ram).unwrap_err(),
                ProvisionError::InvalidRamLimit,
                "RAM {invalid:?} must be rejected"
            );
            let mut bad_disk = valid_request("box", 2);
            bad_disk.quotas.disk_quota_spec = invalid;
            assert_eq!(
                prepare_update_resources(&bad_disk).unwrap_err(),
                ProvisionError::InvalidDiskQuota,
                "disk {invalid:?} must be rejected"
            );
        }
        let mut bad_process = valid_request("box", 2);
        bad_process.quotas.process_limit = "-5";
        assert_eq!(
            prepare_update_resources(&bad_process).unwrap_err(),
            ProvisionError::InvalidProcessLimit
        );
        let mut bad_io = valid_request("box", 2);
        bad_io.quotas.io_limit = "bogus";
        assert_eq!(
            prepare_update_resources(&bad_io).unwrap_err(),
            ProvisionError::InvalidIoLimit
        );
        let mut bad_swap = valid_request("box", 2);
        bad_swap.quotas.swap_limit = "bogus";
        assert_eq!(
            prepare_update_resources(&bad_swap).unwrap_err(),
            ProvisionError::InvalidSwapLimit
        );
        let mut missing = valid_request("box", 2);
        missing.has_existing_environment = false;
        assert_eq!(
            prepare_update_resources(&missing).unwrap_err(),
            ProvisionError::NotFound("box".to_string())
        );
    }

    #[test]
    fn resource_script_covers_unlimited_host_and_vm_paths() {
        let mut request = valid_request("box", 2);
        request.quotas.process_limit = "UNLIMITED";
        request.quotas.io_limit = "Unlimited";
        request.quotas.swap_limit = "HOST";
        request.quotas.cpu_cores = 0;
        request.is_vm = false;
        let script = prepare_update_resources(&request)
            .expect_err("CPU 0 is invalid")
            .to_string();
        assert!(!script.is_empty());

        request.quotas.cpu_cores = 2;
        let plan = prepare_update_resources(&request).expect("valid host swap request");
        assert!(plan.script.contains("config unset 'box' limits.processes"));
        assert!(plan
            .script
            .contains("config unset 'box' limits.memory.swap"));
        assert!(plan.script.contains("device unset 'box' root limits.read"));
        assert!(plan.script.contains("device unset 'box' root limits.write"));
        assert!(plan.script.contains("limits.cpu='2'"));

        request.is_vm = true;
        let vm_plan = prepare_update_resources(&request).expect("valid VM request");
        assert!(!vm_plan.script.contains("limits.processes"));
        assert!(!vm_plan.script.contains("limits.memory.swap"));

        let direct = build_update_resources_script(
            "box",
            &ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "8GiB",
                disk_quota_spec: "40GiB",
                process_limit: "512",
                io_limit: "50MB",
                swap_limit: "4GiB",
            },
            false,
        );
        assert!(direct.contains("limits.cpu='4'"));
        assert!(direct.contains("limits.memory.swap='4GiB'"));
        assert!(direct.contains("root size='40GiB'"));
        assert!(direct.contains("limits.read='50MB' limits.write='50MB'"));
        assert!(direct.contains("@@STAGE:25") && direct.contains("@@STAGE:100"));
    }

    #[test]
    fn os_image_plans_cover_download_remove_and_disk_cache_states() {
        let catalog = vec![OsEntry {
            id: "archlinux".into(),
            alias: "archlinux/latest".into(),
            name: "Arch Linux".into(),
            badge: "Rolling".into(),
            description: String::new(),
            hidden: false,
        }];

        let locked = prepare_download_os_image("archlinux", &catalog, "/tmp/os", true);
        assert_eq!(
            locked.unwrap_err(),
            "Another AIBox task is currently running."
        );
        assert!(
            prepare_download_os_image("unknown", &catalog, "/tmp/os", false)
                .unwrap_err()
                .contains("Unknown OS catalog entry")
        );

        let (id, plan) = prepare_download_os_image("archlinux", &catalog, "/tmp/os", false)
            .expect("download plan");
        assert_eq!(id, "archlinux");
        assert!(plan.script.contains("images:archlinux/latest"));
        assert!(plan.script.contains("incus image import"));
        assert!(plan.script.contains("incus image export"));

        let remove = prepare_remove_os_image("archlinux", "/tmp/os");
        assert!(remove.title.contains("archlinux"));
        assert!(remove
            .script
            .contains("incus image delete 'aibox-archlinux'"));
        assert!(remove
            .script
            .contains("rm -f '/tmp/os/archlinux' '/tmp/os/archlinux.root'"));

        let scratch = std::env::temp_dir().join(format!(
            "aibox-os-cached-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&scratch).expect("mkdir");
        assert!(!is_os_image_cached_on_disk(
            &scratch.to_string_lossy(),
            "archlinux"
        ));
        fs::write(scratch.join("archlinux"), b"meta").expect("write meta");
        assert!(!is_os_image_cached_on_disk(
            &scratch.to_string_lossy(),
            "archlinux"
        ));
        fs::write(scratch.join("archlinux.root"), b"root").expect("write root");
        assert!(is_os_image_cached_on_disk(
            &scratch.to_string_lossy(),
            "archlinux"
        ));
        let _ = fs::remove_dir_all(&scratch);
    }
}
