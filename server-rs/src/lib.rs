pub mod archive;
pub mod config;
pub mod forward;
pub mod gps;
pub mod http;
pub mod model;
pub mod nmea;
pub mod protocol;
pub mod recordings;
pub mod store;

/// Milliseconds since 1970.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
