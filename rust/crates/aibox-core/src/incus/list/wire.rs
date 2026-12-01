use std::collections::{BTreeMap, HashMap};
use std::fmt;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct FlexibleI64(pub(super) i64);

impl<'de> Deserialize<'de> for FlexibleI64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct I64Visitor;
        impl<'de> Visitor<'de> for I64Visitor {
            type Value = FlexibleI64;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an integer, float, string, or null")
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(FlexibleI64(v))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(FlexibleI64(v as i64))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(FlexibleI64(v as i64))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(FlexibleI64(v.trim().parse::<i64>().unwrap_or(0)))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(FlexibleI64(0))
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(FlexibleI64(0))
            }
        }
        deserializer.deserialize_any(I64Visitor)
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct FlexibleString(pub(super) String);

impl<'de> Deserialize<'de> for FlexibleString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrVisitor;
        impl<'de> Visitor<'de> for StrVisitor {
            type Value = FlexibleString;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a string, scalar, or null")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(FlexibleString(v.to_string()))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(FlexibleString(v))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(FlexibleString(v.to_string()))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(FlexibleString(v.to_string()))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(FlexibleString(v.to_string()))
            }

            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(FlexibleString(v.to_string()))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(FlexibleString(String::new()))
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(FlexibleString(String::new()))
            }
        }
        deserializer.deserialize_any(StrVisitor)
    }
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    let opt = Option::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

fn deserialize_string_map<'de, D>(deserializer: D) -> Result<HashMap<String, String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct MapVisitor;
    impl<'de> Visitor<'de> for MapVisitor {
        type Value = HashMap<String, String>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a map of string keys to scalar values, or null")
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(HashMap::new())
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(HashMap::new())
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = HashMap::new();
            while let Some((k, v)) = map.next_entry::<String, FlexibleString>()? {
                out.insert(k, v.0);
            }
            Ok(out)
        }
    }
    deserializer.deserialize_any(MapVisitor)
}

fn deserialize_btreemap_string<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct MapVisitor;
    impl<'de> Visitor<'de> for MapVisitor {
        type Value = BTreeMap<String, String>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a map of string keys to scalar values, or null")
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((k, v)) = map.next_entry::<String, FlexibleString>()? {
                out.insert(k, v.0);
            }
            Ok(out)
        }
    }
    deserializer.deserialize_any(MapVisitor)
}

fn deserialize_devices_map<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, BTreeMap<String, String>>, D::Error>
where
    D: Deserializer<'de>,
{
    struct DevicesVisitor;
    impl<'de> Visitor<'de> for DevicesVisitor {
        type Value = BTreeMap<String, BTreeMap<String, String>>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a map of device maps, or null")
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(BTreeMap::new())
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            #[derive(Deserialize)]
            struct DevWrap(
                #[serde(deserialize_with = "deserialize_btreemap_string")] BTreeMap<String, String>,
            );

            let mut out = BTreeMap::new();
            while let Some((k, v)) = map.next_entry::<String, DevWrap>()? {
                out.insert(k, v.0);
            }
            Ok(out)
        }
    }
    deserializer.deserialize_any(DevicesVisitor)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawIncusInstance {
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) name: String,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) status: String,
    #[serde(rename = "type", deserialize_with = "deserialize_null_default")]
    pub(super) env_type: String,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) profiles: Vec<FlexibleString>,
    #[serde(deserialize_with = "deserialize_string_map")]
    pub(super) config: HashMap<String, String>,
    #[serde(deserialize_with = "deserialize_devices_map")]
    pub(super) devices: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(deserialize_with = "deserialize_devices_map")]
    pub(super) expanded_devices: BTreeMap<String, BTreeMap<String, String>>,
    pub(super) state: Option<RawState>,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) snapshots: Vec<RawSnapshot>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawState {
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) started_at: String,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) memory: RawMemoryState,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) disk: RawDiskMap,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) cpu: RawCpuState,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) network: BTreeMap<String, RawNetInterface>,
}

impl RawState {
    pub(super) fn is_empty(&self) -> bool {
        self.started_at.is_empty()
            && self.memory.usage.0 == 0
            && self.memory.total.0 == 0
            && self.memory.swap_usage.0 == 0
            && self.disk.root.usage.0 == 0
            && self.disk.root.total.0 == 0
            && self.cpu.usage.0 == 0
            && self.network.is_empty()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawMemoryState {
    pub(super) usage: FlexibleI64,
    pub(super) total: FlexibleI64,
    pub(super) swap_usage: FlexibleI64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawDiskMap {
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) root: RawDiskState,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawDiskState {
    pub(super) usage: FlexibleI64,
    pub(super) total: FlexibleI64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawCpuState {
    pub(super) usage: FlexibleI64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawNetInterface {
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) host_name: String,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) counters: RawNetCounters,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) addresses: Vec<RawNetAddress>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawNetCounters {
    pub(super) bytes_received: FlexibleI64,
    pub(super) bytes_sent: FlexibleI64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawNetAddress {
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) family: String,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) scope: String,
    #[serde(deserialize_with = "deserialize_null_default")]
    pub(super) address: String,
}

#[derive(Debug, Default)]
pub(super) struct RawSnapshot {
    pub(super) name: String,
    pub(super) size: FlexibleI64,
}

impl<'de> Deserialize<'de> for RawSnapshot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SnapVisitor;
        impl<'de> Visitor<'de> for SnapVisitor {
            type Value = RawSnapshot;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a snapshot object or ignored scalar")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut snap = RawSnapshot::default();
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "name" => {
                            let val: FlexibleString = map.next_value()?;
                            snap.name = val.0;
                        }
                        "size" => {
                            snap.size = map.next_value()?;
                        }
                        _ => {
                            let _: de::IgnoredAny = map.next_value()?;
                        }
                    }
                }
                Ok(snap)
            }

            fn visit_str<E: de::Error>(self, _v: &str) -> Result<Self::Value, E> {
                Ok(RawSnapshot::default())
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawSnapshot::default())
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawSnapshot::default())
            }
        }
        deserializer.deserialize_any(SnapVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_instance(json: &str) -> RawIncusInstance {
        serde_json::from_str(json).expect("wire struct must accept the payload")
    }

    #[test]
    fn missing_and_null_fields_degrade_to_defaults() {
        let instance = parse_instance(
            r#"{"name":null,"status":null,"type":null,"profiles":null,"config":null,
                "devices":null,"expanded_devices":null,"state":null,"snapshots":null}"#,
        );
        assert!(instance.name.is_empty());
        assert!(instance.status.is_empty());
        assert!(instance.env_type.is_empty());
        assert!(instance.profiles.is_empty());
        assert!(instance.config.is_empty());
        assert!(instance.devices.is_empty());
        assert!(instance.expanded_devices.is_empty());
        assert!(instance.state.is_none());
        assert!(instance.snapshots.is_empty());

        let empty = parse_instance("{}");
        assert!(empty.name.is_empty());
        assert!(empty.state.is_none());
    }

    #[test]
    fn scalar_and_null_values_are_coerced_without_panicking() {
        let instance = parse_instance(
            r#"{
                "name": "box-42",
                "status": "Running",
                "type": "container",
                "profiles": [1, null, "ai-gui", 2.5],
                "config": {"a": 1, "b": null, "c": 2.5, "d": true},
                "devices": {"root": null, "eth0": {"type": 5, "size": null}},
                "expanded_devices": {"root": {"size": "35GiB"}},
                "state": {
                    "started_at": "2026-11-29T10:00:00Z",
                    "memory": {"usage": "12", "total": null, "swap_usage": 1.9},
                    "disk": {"root": {"usage": "bad", "total": -7}},
                    "cpu": {"usage": null},
                    "network": {
                        "eth0": {
                            "host_name": "eth0-host",
                            "counters": {"bytes_received": "10", "bytes_sent": null},
                            "addresses": [{"family": "inet", "scope": null, "address": "10.0.0.5"}]
                        }
                    }
                },
                "snapshots": ["legacy", null, {"name": 7, "size": "oops", "extra": [1, 2]}],
                "unknown_field": {"nested": true}
            }"#,
        );

        assert_eq!(instance.name, "box-42");
        assert_eq!(instance.status, "Running");
        assert_eq!(instance.env_type, "container");
        assert_eq!(
            instance
                .profiles
                .iter()
                .map(|p| p.0.as_str())
                .collect::<Vec<_>>(),
            vec!["1", "", "ai-gui", "2.5"]
        );
        assert_eq!(instance.config["a"], "1");
        assert_eq!(instance.config["b"], "");
        assert_eq!(instance.config["c"], "2.5");
        assert_eq!(instance.config["d"], "true");
        assert!(instance.devices["root"].is_empty());
        assert_eq!(instance.devices["eth0"]["type"], "5");
        assert_eq!(instance.devices["eth0"]["size"], "");
        assert_eq!(instance.expanded_devices["root"]["size"], "35GiB");

        let state = instance.state.expect("state");
        assert_eq!(state.started_at, "2026-11-29T10:00:00Z");
        assert_eq!(state.memory.usage.0, 12);
        assert_eq!(state.memory.total.0, 0);
        assert_eq!(state.memory.swap_usage.0, 1);
        assert_eq!(state.disk.root.usage.0, 0);
        assert_eq!(state.disk.root.total.0, -7);
        assert_eq!(state.cpu.usage.0, 0);
        assert_eq!(state.network["eth0"].host_name, "eth0-host");
        assert_eq!(state.network["eth0"].counters.bytes_received.0, 10);
        assert_eq!(state.network["eth0"].counters.bytes_sent.0, 0);
        assert_eq!(state.network["eth0"].addresses[0].family, "inet");
        assert!(state.network["eth0"].addresses[0].scope.is_empty());
        assert_eq!(state.network["eth0"].addresses[0].address, "10.0.0.5");

        assert_eq!(instance.snapshots.len(), 3);
        assert!(instance.snapshots[0].name.is_empty());
        assert!(instance.snapshots[1].name.is_empty());
        assert_eq!(instance.snapshots[2].name, "7");
        assert_eq!(instance.snapshots[2].size.0, 0);
    }

    #[test]
    fn wrong_scalar_type_is_a_typed_error_not_a_panic() {
        let err = serde_json::from_str::<RawIncusInstance>(r#"{"name": 42}"#)
            .expect_err("a numeric instance name must be reported as an error");
        assert!(
            err.to_string().contains("expected a string"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn state_empty_detection_handles_default_values() {
        assert!(RawState::default().is_empty());
        let state = RawState {
            network: BTreeMap::from([("eth0".to_string(), RawNetInterface::default())]),
            ..RawState::default()
        };
        assert!(!state.is_empty());

        let state = RawState {
            started_at: "2026-11-29T10:00:00Z".to_string(),
            ..RawState::default()
        };
        assert!(!state.is_empty());
    }

    #[test]
    fn flexible_visitors_cover_scalars_and_duplicate_keys() {
        let instance = parse_instance(
            r#"{
                "name": "flex-box",
                "status": "Running",
                "type": "container",
                "profiles": ["a\u00e9", -7, 18446744073709551615, 2.5, true, null],
                "config": {
                    "flag": true,
                    "ratio": 2.5,
                    "nil": null,
                    "negative": -7,
                    "large": 18446744073709551615
                },
                "devices": {},
                "expanded_devices": {},
                "snapshots": [
                    {"name": "first", "name": "last", "size": 7.9, "extra": [1, {"nested": true}]},
                    {"name": "text-size", "size": "oops"},
                    {"name": "null-size", "size": null, "unknown": {"items": [1, 2]}},
                    "legacy",
                    null
                ],
                "unknown": [1, {"nested": true}]
            }"#,
        );

        assert_eq!(
            instance
                .profiles
                .iter()
                .map(|profile| profile.0.as_str())
                .collect::<Vec<_>>(),
            vec!["aé", "-7", "18446744073709551615", "2.5", "true", ""]
        );
        assert_eq!(instance.config["flag"], "true");
        assert_eq!(instance.config["ratio"], "2.5");
        assert_eq!(instance.config["nil"], "");
        assert_eq!(instance.config["negative"], "-7");
        assert_eq!(instance.config["large"], "18446744073709551615");

        assert_eq!(instance.snapshots.len(), 5);
        assert_eq!(instance.snapshots[0].name, "last");
        assert_eq!(instance.snapshots[0].size.0, 7);
        assert_eq!(instance.snapshots[1].size.0, 0);
        assert_eq!(instance.snapshots[2].name, "null-size");
        assert_eq!(instance.snapshots[2].size.0, 0);
        assert!(instance.snapshots[3].name.is_empty());
        assert!(instance.snapshots[4].name.is_empty());

        let devices_error = serde_json::from_str::<RawIncusInstance>(r#"{"devices": 42}"#)
            .expect_err("scalar devices must be a typed error");
        assert!(
            devices_error
                .to_string()
                .contains("expected a map of device maps"),
            "unexpected error: {devices_error}"
        );
        let config_error = serde_json::from_str::<RawIncusInstance>(r#"{"config": []}"#)
            .expect_err("array config must be a typed error");
        assert!(
            config_error
                .to_string()
                .contains("expected a map of string keys"),
            "unexpected error: {config_error}"
        );
    }
}
