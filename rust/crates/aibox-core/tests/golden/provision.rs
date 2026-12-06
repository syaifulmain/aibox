use crate::common;
use aibox_core::*;
use serde_json::{json, Value};

fn dispatch(fn_name: &str, _case: &str, args: &Value) -> Value {
    match fn_name {
        "Backend::createEnvironmentScript" => {
            json!(provision::create::build_create_environment_script(
                &provision::create::CreateScriptSpec {
                    environment_name: args["name"].as_str().expect("name"),
                    local_alias: args["localAlias"].as_str().expect("localAlias"),
                    remote_image: args["remoteImage"].as_str().expect("remoteImage"),
                    host_workspace_path: args["workspace"].as_str().expect("workspace"),
                    host_environment_root: args["workspace"].as_str().expect("workspace"),
                    container_workspace_path: "/home/workspace",
                    cache_base_path: args["cacheBase"].as_str().expect("cacheBase"),
                    profile_flags: args["profileFlags"].as_str().expect("profileFlags"),
                    quotas: provision::ResourceQuotasSpec {
                        cpu_cores: args["cpuCores"].as_i64().expect("cpuCores") as i32,
                        ram_limit_spec: args["ramGiB"].as_str().expect("ramGiB"),
                        disk_quota_spec: args["diskGiB"].as_str().expect("diskGiB"),
                        process_limit: args["processLimit"].as_str().expect("processLimit"),
                        io_limit: args["ioLimit"].as_str().expect("ioLimit"),
                        swap_limit: args["swapLimit"].as_str().expect("swapLimit"),
                    },
                    has_x11: args["x11"].as_bool().expect("x11"),
                    is_vm: args["isVm"].as_bool().expect("isVm"),
                    display_bridge: provision::create::DisplayBridgeSetup::LegacyX11Socket,
                    user_setup_snippet: "",
                    tool_packs: &[],
                }
            ))
        }
        "Backend::cloneEnvironmentScript" => {
            let cidrs: Vec<String> = args["resolvedCidrs"]
                .as_array()
                .expect("resolvedCidrs")
                .iter()
                .map(|v| v.as_str().expect("cidr").to_string())
                .collect();
            json!(provision::clone::build_clone_environment_script(
                &provision::clone::CloneScriptSpec {
                    source_name: args["sourceName"].as_str().expect("sourceName"),
                    new_name: args["newName"].as_str().expect("newName"),
                    host_workspace_path: args["workspace"].as_str().expect("workspace"),
                    source_workspace_path: "",
                    host_environment_root: "",
                    container_workspace_path: "/home/workspace",
                    quotas: provision::ResourceQuotasSpec {
                        cpu_cores: args["cpuCores"].as_i64().expect("cpuCores") as i32,
                        ram_limit_spec: args["ramGiB"].as_str().expect("ramGiB"),
                        disk_quota_spec: args["diskGiB"].as_str().expect("diskGiB"),
                        process_limit: args["processLimit"].as_str().expect("processLimit"),
                        io_limit: args["ioLimit"].as_str().expect("ioLimit"),
                        swap_limit: args["swapLimit"].as_str().expect("swapLimit"),
                    },
                    should_start_after: args["startAfter"].as_bool().expect("startAfter"),
                    network_mode: args["netMode"].as_str().expect("netMode"),
                    network_allowlist: args["netAllowlist"].as_str().expect("netAllowlist"),
                    resolved_cidrs: &cidrs,
                    is_vm: args["isVm"].as_bool().expect("isVm"),
                }
            ))
        }
        "Backend::updateResourcesScript" => {
            json!(provision::resources::build_update_resources_script(
                args["name"].as_str().expect("name"),
                &provision::ResourceQuotasSpec {
                    cpu_cores: args["cpuCores"].as_i64().expect("cpuCores") as i32,
                    ram_limit_spec: args["ramGiB"].as_str().expect("ramGiB"),
                    disk_quota_spec: args["diskGiB"].as_str().expect("diskGiB"),
                    process_limit: args["processLimit"].as_str().expect("processLimit"),
                    io_limit: args["ioLimit"].as_str().expect("ioLimit"),
                    swap_limit: args["swapLimit"].as_str().expect("swapLimit"),
                },
                args["isVm"].as_bool().expect("isVm"),
            ))
        }
        "Backend::buildPrepareScript" => {
            json!(provision::lifecycle::build_prepare_enter_script(
                &provision::lifecycle::PrepareEnterScriptSpec {
                    environment_name: args["name"].as_str().expect("name"),
                    auto_snapshot_snippet: "",
                    allowlist_refresh_snippet: args["allowRefresh"].as_str().expect("allowRefresh"),
                    desktop_refresh: provision::lifecycle::DesktopRefreshMode::LegacyXhostLocal,
                }
            ))
        }
        "Backend::startEnvironmentScript" => {
            json!(provision::lifecycle::build_start_environment_script(
                args["name"].as_str().expect("name"),
                "",
                "",
                "",
            ))
        }
        "Backend::stopEnvironmentScript" => {
            json!(provision::lifecycle::build_stop_environment_script(
                args["name"].as_str().expect("name"),
                args["includeAutoSnapshot"]
                    .as_bool()
                    .expect("includeAutoSnapshot"),
                "",
                "",
            ))
        }
        "Backend::enterIncusExecArgs" => {
            json!(provision::lifecycle::build_enter_incus_exec_args(
                &provision::lifecycle::EnterExecSpec {
                    environment_name: args["name"].as_str().expect("name"),
                    remote_env_path: args["remoteEnvPath"].as_str().expect("remoteEnvPath"),
                    container_workspace_path: util::paths::CONTAINER_WORKSPACE_PATH,
                    display: args["display"].as_str().expect("display"),
                    term: args["term"].as_str().expect("term"),
                    extra_env: &[],
                    login_user: None,
                    use_legacy_display_fallback: true,
                }
            ))
        }
        "Backend::execIncusCommandArgs" => {
            let cmd: Vec<String> = args["cmd"]
                .as_array()
                .expect("cmd")
                .iter()
                .map(|v| v.as_str().expect("arg").to_string())
                .collect();
            json!(provision::lifecycle::build_exec_incus_command_args(
                &provision::lifecycle::ExecCommandSpec {
                    environment_name: args["name"].as_str().expect("name"),
                    command: &cmd,
                    remote_env_path: args["remoteEnvPath"].as_str().expect("remoteEnvPath"),
                    container_workspace_path: util::paths::CONTAINER_WORKSPACE_PATH,
                    extra_env: &[],
                    login_user: None,
                }
            ))
        }
        "Backend::buildEnterCommand" => {
            json!(provision::lifecycle::build_enter_shell_command(
                &provision::lifecycle::EnterCommandSpec {
                    environment_name: args["name"].as_str().expect("name"),
                    remote_env_path: args["remoteEnvPath"].as_str().expect("remoteEnvPath"),
                    extra_env: &[],
                    login_user: None,
                    use_legacy_display_fallback: true,
                }
            ))
        }
        other => panic!("unregistered golden function: {other}"),
    }
}

#[test]
fn replay() {
    common::replay_jsonl("provision", dispatch);
}
