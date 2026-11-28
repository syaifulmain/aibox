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
