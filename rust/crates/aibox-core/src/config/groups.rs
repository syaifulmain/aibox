//! Display-only environment groups for the GUI list pane.
//!
//! Groups never change Incus state, backups, snapshots, or CLI behaviour. They
//! only decide how environment rows are arranged, so every helper here edits a
//! cloned [`Config`] the caller can persist through the normal config path.

use serde::{Deserialize, Serialize};

use crate::config::error::ConfigError;
use crate::config::model::Config;

/// Longest accepted group label. Group names are display text, not identifiers,
/// so the limit only keeps the list header readable.
pub const MAX_GROUP_NAME_CHARS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentGroup {
    pub name: String,
    /// Environment names in display order. Unknown names are ignored by the
    /// GUI so a wiped environment cannot break the group list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environments: Vec<String>,
}

pub fn validate_group_name(raw_name: &str) -> Result<String, ConfigError> {
    let name = raw_name.trim();
    if name.is_empty() {
        return Err(ConfigError::invalid(
            "environmentGroups",
            "Group name is required.",
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(ConfigError::invalid(
            "environmentGroups",
            "Group name must not contain control characters.",
        ));
    }
    if name.chars().count() > MAX_GROUP_NAME_CHARS {
        return Err(ConfigError::invalid(
            "environmentGroups",
            format!("Group name must be {MAX_GROUP_NAME_CHARS} characters or fewer."),
        ));
    }
    if name.eq_ignore_ascii_case("ungrouped") {
        return Err(ConfigError::invalid(
            "environmentGroups",
            "'Ungrouped' is reserved for environments outside a group.",
        ));
    }
    Ok(name.to_string())
}

pub fn add_group(config: &Config, raw_name: &str) -> Result<Config, ConfigError> {
    let name = validate_group_name(raw_name)?;
    if config
        .environment_groups
        .iter()
        .any(|group| group.name.eq_ignore_ascii_case(&name))
    {
        return Err(ConfigError::invalid(
            "environmentGroups",
            format!("Group '{name}' already exists."),
        ));
    }
    let mut next = config.clone();
    next.environment_groups.push(EnvironmentGroup {
        name,
        environments: Vec::new(),
    });
    Ok(next)
}

pub fn delete_group(config: &Config, name: &str) -> Result<Config, ConfigError> {
    if !config
        .environment_groups
        .iter()
        .any(|group| group.name == name)
    {
        return Err(ConfigError::invalid(
            "environmentGroups",
            format!("Group '{name}' does not exist."),
        ));
    }
    let mut next = config.clone();
    next.environment_groups.retain(|group| group.name != name);
    Ok(next)
}

/// Moves `environment_name` into `group_name`, or out of every group when
/// `group_name` is empty. The move is display-only: the environment itself is
/// never touched.
pub fn assign_environment(
    config: &Config,
    environment_name: &str,
    group_name: &str,
) -> Result<Config, ConfigError> {
    let environment_name = environment_name.trim();
    if environment_name.is_empty() {
        return Err(ConfigError::invalid(
            "environmentGroups",
            "Environment name is required.",
        ));
    }
    let group_name = group_name.trim();
    if !group_name.is_empty()
        && !config
            .environment_groups
            .iter()
            .any(|group| group.name == group_name)
    {
        return Err(ConfigError::invalid(
            "environmentGroups",
            format!("Group '{group_name}' does not exist."),
        ));
    }

    let mut next = config.clone();
    for group in &mut next.environment_groups {
        group
            .environments
            .retain(|member| member != environment_name);
    }
    if !group_name.is_empty() {
        if let Some(group) = next
            .environment_groups
            .iter_mut()
            .find(|group| group.name == group_name)
        {
            group.environments.push(environment_name.to_string());
        }
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config::new_defaults("/tmp/ws", "/tmp/os")
    }

    #[test]
    fn add_group_trims_rejects_duplicates_and_reserved_names() {
        let cfg = add_group(&config(), "  Final Projects  ").expect("add group");
        assert_eq!(cfg.environment_groups.len(), 1);
        assert_eq!(cfg.environment_groups[0].name, "Final Projects");
        assert!(cfg.environment_groups[0].environments.is_empty());

        let duplicate = add_group(&cfg, "final projects").expect_err("case-insensitive duplicate");
        assert!(duplicate.to_string().contains("already exists"));

        assert!(add_group(&config(), "   ").is_err());
        assert!(add_group(&config(), "ungrouped").is_err());
        assert!(add_group(&config(), "bad\u{7}name").is_err());
        assert!(add_group(&config(), &"x".repeat(MAX_GROUP_NAME_CHARS + 1)).is_err());
    }

    #[test]
    fn assign_moves_environment_between_groups_and_back_out() {
        let cfg = add_group(&config(), "Tugas Akhir").expect("first group");
        let cfg = add_group(&cfg, "Templates").expect("second group");
        let cfg =
            assign_environment(&cfg, "tugas-akhir-1", "Tugas Akhir").expect("assign first group");
        assert_eq!(
            cfg.environment_groups[0].environments,
            vec!["tugas-akhir-1"]
        );

        let cfg = assign_environment(&cfg, "tugas-akhir-1", "Templates").expect("move group");
        assert!(cfg.environment_groups[0].environments.is_empty());
        assert_eq!(
            cfg.environment_groups[1].environments,
            vec!["tugas-akhir-1"]
        );

        let cfg = assign_environment(&cfg, "tugas-akhir-1", "").expect("leave group");
        assert!(cfg
            .environment_groups
            .iter()
            .all(|group| group.environments.is_empty()));

        assert!(assign_environment(&cfg, "", "Templates").is_err());
        assert!(assign_environment(&cfg, "tugas-akhir-1", "Missing").is_err());
    }

    #[test]
    fn deleting_a_group_only_drops_the_display_bucket() {
        let cfg = add_group(&config(), "Tugas Akhir").expect("group");
        let cfg = assign_environment(&cfg, "tugas-akhir-1", "Tugas Akhir").expect("assign");
        let cfg = delete_group(&cfg, "Tugas Akhir").expect("delete");
        assert!(cfg.environment_groups.is_empty());
        assert!(delete_group(&cfg, "Tugas Akhir").is_err());
    }

    #[test]
    fn groups_serialize_camel_case_and_stay_out_of_empty_configs() {
        let empty = serde_json::to_value(config()).expect("serialize defaults");
        assert!(empty.get("environmentGroups").is_none());

        let cfg = add_group(&config(), "Tugas Akhir").expect("group");
        let cfg = assign_environment(&cfg, "tugas-akhir-1", "Tugas Akhir").expect("assign");
        let value = serde_json::to_value(cfg).expect("serialize group");
        assert_eq!(
            value["environmentGroups"][0]["name"],
            serde_json::json!("Tugas Akhir")
        );
        assert_eq!(
            value["environmentGroups"][0]["environments"],
            serde_json::json!(["tugas-akhir-1"])
        );
    }

    #[test]
    fn config_load_restores_groups_and_drops_invalid_entries() {
        let raw = r#"{
            "version": 1,
            "environmentGroups": [
                {"name": "  Tugas Akhir  ", "environments": ["dev", "dev", ""]},
                {"name": "tugas akhir", "environments": ["lab"]},
                {"name": "   ", "environments": ["lab"]},
                {"name": "Bad\u0007Name", "environments": ["lab"]}
            ]
        }"#;
        let cfg = crate::config::load_from_str_checked(raw, "/tmp/ws", "/tmp/os")
            .expect("load config with groups");
        assert_eq!(cfg.environment_groups.len(), 1);
        assert_eq!(cfg.environment_groups[0].name, "Tugas Akhir");
        assert_eq!(cfg.environment_groups[0].environments, vec!["dev"]);
        assert!(!cfg.extra.contains_key("environmentGroups"));
    }
}
