use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::defaults::{default_os_entries, OsEntry};
use crate::util::format::format_bytes;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OsCatalogEntry {
    pub id: String,
    pub alias: String,
    pub name: String,
    pub badge: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    pub downloaded: bool,
    pub downloading: bool,
    pub size_text: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawIncusImage {
    size: i64,
    aliases: Vec<RawImageAlias>,
    properties: RawImageProperties,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawImageAlias {
    name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawImageProperties {
    os: String,
    release: String,
}

pub fn catalog_for_entries(
    entries: &[OsEntry],
    images_json: &[u8],
    downloading_id: &str,
    storage_path: &str,
) -> Vec<OsCatalogEntry> {
    let mut cached_aliases: HashMap<String, i64> = HashMap::new();
    if let Ok(images) = serde_json::from_slice::<Vec<RawIncusImage>>(images_json) {
        for img in &images {
            let size = img.size;
            for alias in &img.aliases {
                if !alias.name.is_empty() {
                    cached_aliases.insert(alias.name.clone(), size);
                }
            }
            if !img.properties.os.is_empty() {
                let os = img.properties.os.to_lowercase();
                let rel = img.properties.release.to_lowercase();
                cached_aliases.insert(format!("{os}/{rel}"), size);
            }
        }
    }

    let mut list = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.id.is_empty() {
            continue;
        }
        let local_alias = format!("aibox-{}", entry.id);
        let entry_alias_lower = entry.alias.trim().to_lowercase();
        let in_incus = cached_aliases.contains_key(&local_alias)
            || (!entry_alias_lower.is_empty() && cached_aliases.contains_key(&entry_alias_lower));
        let mut size_bytes = cached_aliases
            .get(&local_alias)
            .or_else(|| {
                (!entry_alias_lower.is_empty())
                    .then(|| cached_aliases.get(&entry_alias_lower))
                    .flatten()
            })
            .copied()
            .unwrap_or(0);

        let mut saved_on_disk = false;
        if !storage_path.is_empty() {
            let meta_path = Path::new(storage_path).join(&entry.id);
            let rootfs_path = Path::new(storage_path).join(format!("{}.root", entry.id));
            if let (Ok(m1), Ok(m2)) = (fs::metadata(&meta_path), fs::metadata(&rootfs_path)) {
                saved_on_disk = m1.is_file() && m1.len() > 0 && m2.is_file() && m2.len() > 0;
                if !in_incus && saved_on_disk {
                    size_bytes = (m1.len() + m2.len()) as i64;
                }
            }
        }

        let downloaded = in_incus || saved_on_disk;
        let cache_text = if in_incus {
            format!("Cached \u{00b7} {}", format_bytes(size_bytes))
        } else if saved_on_disk {
            format!("Saved \u{00b7} {}", format_bytes(size_bytes))
        } else {
            "Not Cached".to_string()
        };

        list.push(OsCatalogEntry {
            id: entry.id.clone(),
            alias: entry.alias.clone(),
            name: entry.name.clone(),
            badge: entry.badge.clone(),
            description: entry.description.clone(),
            hidden: entry.hidden,
            downloaded,
            downloading: entry.id == downloading_id,
            size_text: cache_text,
        });
    }

    list
}

pub fn build_os_catalog(images_json: &[u8], downloading_id: &str) -> Vec<OsCatalogEntry> {
    catalog_for_entries(&default_os_entries(), images_json, downloading_id, "")
}

pub fn catalog_for_entries_json(
    entries: &[OsEntry],
    images_json: &[u8],
    downloading_id: &str,
    storage_path: &str,
) -> String {
    let list = catalog_for_entries(entries, images_json, downloading_id, storage_path);
    serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string())
}

pub fn build_os_catalog_json(images_json: &[u8], downloading_id: &str) -> String {
    let list = build_os_catalog(images_json, downloading_id);
    serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(prefix: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn os_catalog_marks_downloaded_images_match_qt_test() {
        let images_json = br#"[
            {
                "size": 146800640,
                "aliases": [ { "name": "aibox-ubuntu-24.04" } ]
            }
        ]"#;
        let catalog = build_os_catalog(images_json, "");
        assert!(catalog.len() >= 6);
        let first = &catalog[0];
        assert_eq!(first.id, "ubuntu-24.04");
        assert!(first.downloaded);
    }

    #[test]
    fn os_storage_cache_marks_entry_downloaded_match_qt_test() {
        let dir = unique_temp_dir("aibox-os-cache-test");
        fs::write(dir.join("cached-os"), b"metadata").expect("write metadata");
        fs::write(dir.join("cached-os.root"), b"rootfs").expect("write rootfs");

        let entries = vec![OsEntry {
            id: "cached-os".to_string(),
            alias: "cached/os".to_string(),
            name: "Cached OS".to_string(),
            badge: "Test".to_string(),
            description: String::new(),
            hidden: false,
        }];
        let catalog = catalog_for_entries(&entries, b"[]", "", &dir.to_string_lossy());
        assert_eq!(catalog.len(), 1);
        assert!(catalog[0].downloaded);
        assert!(catalog[0].size_text.starts_with("Saved"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_catalog_input_yields_an_empty_or_not_downloaded_list() {
        for invalid in [b"not-json".as_slice(), b"{}".as_slice()] {
            let catalog = build_os_catalog(invalid, "");
            assert!(!catalog.is_empty(), "default OS entries are always listed");
            assert!(catalog.iter().all(|entry| !entry.downloaded));
            assert!(catalog.iter().all(|entry| entry.size_text == "Not Cached"));
        }

        let entries = vec![
            OsEntry {
                id: String::new(),
                alias: "ignored".into(),
                name: "Ignored".into(),
                badge: "".into(),
                description: "".into(),
                hidden: false,
            },
            OsEntry {
                id: "arch".into(),
                alias: " ARCH/Latest ".into(),
                name: "Arch".into(),
                badge: "Rolling".into(),
                description: "desc".into(),
                hidden: false,
            },
        ];
        let catalog = catalog_for_entries(&entries, b"[]", "arch", "");
        assert_eq!(catalog.len(), 1);
        assert!(!catalog[0].downloaded);
        assert_eq!(catalog[0].size_text, "Not Cached");
        assert!(catalog[0].downloading);

        let parsed: serde_json::Value =
            serde_json::from_str(&catalog_for_entries_json(&entries, b"[]", "", ""))
                .expect("catalog JSON");
        assert_eq!(parsed[0]["id"], "arch");
        assert_eq!(parsed[0]["badge"], "Rolling");
        assert!(
            !serde_json::from_str::<serde_json::Value>(&build_os_catalog_json(b"[]", ""))
                .expect("default catalog JSON")
                .as_array()
                .expect("array")
                .is_empty()
        );
    }

    #[test]
    fn incus_aliases_and_disk_files_are_recognised_independently() {
        let entries = vec![
            OsEntry {
                id: "by-alias".into(),
                alias: "Images/Fedora".into(),
                name: "Fedora".into(),
                badge: "".into(),
                description: "".into(),
                hidden: false,
            },
            OsEntry {
                id: "by-properties".into(),
                alias: "debian/13".into(),
                name: "Properties".into(),
                badge: "".into(),
                description: "".into(),
                hidden: false,
            },
            OsEntry {
                id: "by-local-alias".into(),
                alias: "unused".into(),
                name: "Local".into(),
                badge: "".into(),
                description: "".into(),
                hidden: false,
            },
        ];
        let images = br#"[
            {"size":1048576,"aliases":[{"name":"images/fedora"}],"properties":{}},
            {"size":2097152,"aliases":[],"properties":{"os":"Debian","release":"13"}},
            {"size":-1,"aliases":[{"name":"aibox-by-local-alias"}],"properties":{}},
            {"size":1024,"aliases":[{"name":""}],"properties":{"os":"","release":"x"}}
        ]"#;
        let catalog = catalog_for_entries(&entries, images, "", "");
        assert_eq!(catalog.len(), 3);
        assert_eq!(catalog[0].size_text, "Cached · 1 MiB");
        assert_eq!(catalog[1].size_text, "Cached · 2 MiB");
        assert_eq!(catalog[2].size_text, "Cached · 0 MiB");

        let dir = unique_temp_dir("aibox-os-partial-cache");
        fs::write(dir.join("by-alias"), b"meta").expect("write meta");
        let partial = catalog_for_entries(&entries[..1], b"[]", "", &dir.to_string_lossy());
        assert!(
            !partial[0].downloaded,
            "a lone metadata file is not a cache"
        );
        fs::write(dir.join("by-alias.root"), b"root").expect("write rootfs");
        let complete = catalog_for_entries(&entries[..1], b"[]", "", &dir.to_string_lossy());
        assert!(complete[0].downloaded);
        assert!(complete[0].size_text.starts_with("Saved · "));
        let _ = fs::remove_dir_all(&dir);
    }
}
