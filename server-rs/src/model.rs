//! JSON shared with the ground-node firmware (`sensor.cpp`) and other drones.
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

/// ArduinoJson writes NaN as `null`; treat that like a missing value.
fn nullable<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientData {
    pub core: Core,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<SensorData>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Core {
    /// Command: `hi`, `rval`, `rlog` or `bye`.
    pub ccmd: String,
    #[serde(default, deserialize_with = "nullable")]
    pub fox: i64,
    /// Node clock, then its oldest and newest reading, in Unix seconds.
    #[serde(default, deserialize_with = "nullable")]
    pub fts: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub ftso: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub ftsr: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub lat: f64,
    #[serde(default, deserialize_with = "nullable")]
    pub lon: f64,
    #[serde(default, deserialize_with = "nullable")]
    pub elev: f64,
    /// Everything else the node sent, kept as is.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SensorData {
    #[serde(default, deserialize_with = "nullable")]
    pub fox: i64,
    /// Number of readings the node says it put in `dump`.
    #[serde(default, deserialize_with = "nullable")]
    pub dlen: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub ftso: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub dump: Vec<Reading>,
}

/// One sample. Only the timestamp matters to the server; the sensor values
/// pass through untouched, so new firmware fields need no server change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    #[serde(alias = "rts")]
    pub ts: i64,
    #[serde(flatten)]
    pub values: Map<String, Value>,
}

/// The `serv` object. An empty `srep` tells the node the upload failed.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Reply {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub srep: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sip: Option<String>,
    pub sts: i64,
    pub stsb: i64,
    pub stse: i64,
}
