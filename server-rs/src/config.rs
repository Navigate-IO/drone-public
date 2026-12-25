//! `server_config.json`: same keys as the Java server, plus `lteBridgeUrl`.
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub ip_address: String,
    pub port_number: u16,
    pub team_name: String,
    /// Milliseconds since 1970; negative means "when the server started".
    pub take_off_time: i64,
    /// The address ground nodes reach us on, echoed back to them as `sip`.
    pub actual_ip_address: String,
    /// Comma-separated URLs of the other drones on the mesh.
    pub other_drones_urls: String,
    /// LTE bridge ids of the other drones. Empty means broadcast to all.
    pub lte_drone_targets: Vec<String>,
    pub lte_bridge_url: String,
    pub drone_gps_serial_device: String,
    pub drone_gps_baud_rate: u32,
    pub drone_gps_auto_port_scan: bool,
    pub drone_gps_publish_interval_seconds: i64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            ip_address: "0.0.0.0".into(),
            port_number: 80,
            team_name: "NavigateIO".into(),
            take_off_time: -1,
            actual_ip_address: "192.168.40.20".into(),
            other_drones_urls: String::new(),
            lte_drone_targets: vec![],
            lte_bridge_url: "http://localhost:8099".into(),
            drone_gps_serial_device: "/dev/ttyUSB0".into(),
            drone_gps_baud_rate: 9600,
            drone_gps_auto_port_scan: false,
            drone_gps_publish_interval_seconds: 60,
        }
    }
}

impl Config {
    /// A missing file means defaults; an unreadable or broken one is an error.
    pub fn load(path: &str) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|e| format!("{path}: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("{path} not found, using defaults");
                Self::parse("{}")
            }
            Err(e) => Err(format!("{path}: {e}")),
        }
    }

    pub fn parse(json: &str) -> Result<Self, String> {
        let mut c: Config = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if c.take_off_time < 0 {
            c.take_off_time = crate::now_ms();
        }
        if c.drone_gps_baud_rate == 0 {
            c.drone_gps_baud_rate = 9600;
        }
        if c.drone_gps_publish_interval_seconds <= 0 {
            c.drone_gps_publish_interval_seconds = 60;
        }
        c.lte_drone_targets.retain_mut(|t| {
            *t = t.trim().to_string();
            !t.is_empty()
        });
        Ok(c)
    }

    /// Peer URLs. One without a path gets `/messenger`: a peer's `/` forwards
    /// what it receives, so two drones would relay to each other forever.
    pub fn mesh_peers(&self) -> Vec<String> {
        self.other_drones_urls
            .split(',')
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(|url| {
                let after_scheme = url.find("://").map_or(0, |i| i + 3);
                match url[after_scheme..].split_once('/') {
                    None | Some((_, "")) => format!("{}/messenger", url.trim_end_matches('/')),
                    Some(_) => url.to_string(),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_object_gives_the_java_defaults() {
        let c = Config::parse("{}").unwrap();
        assert_eq!(c.port_number, 80);
        assert_eq!(c.team_name, "NavigateIO");
        assert_eq!(c.actual_ip_address, "192.168.40.20");
        assert_eq!(c.drone_gps_baud_rate, 9600);
        assert_eq!(c.drone_gps_publish_interval_seconds, 60);
        assert!(c.mesh_peers().is_empty());
        assert!(c.lte_drone_targets.is_empty());
    }

    #[test]
    fn reads_the_config_file_the_pis_use() {
        let c = Config::parse(include_str!("../../deployment/server_config.json")).unwrap();
        assert_eq!(c.lte_drone_targets, ["drone_1"]);
        assert_eq!(c.drone_gps_publish_interval_seconds, 30);
    }

    #[test]
    fn negative_take_off_time_becomes_now() {
        assert!(Config::parse(r#"{"takeOffTime":-1}"#).unwrap().take_off_time > 1_700_000_000_000);
        assert_eq!(Config::parse(r#"{"takeOffTime":5}"#).unwrap().take_off_time, 5);
    }

    #[test]
    fn non_positive_gps_numbers_fall_back() {
        let c = Config::parse(r#"{"droneGpsBaudRate":0,"droneGpsPublishIntervalSeconds":-5}"#).unwrap();
        assert_eq!((c.drone_gps_baud_rate, c.drone_gps_publish_interval_seconds), (9600, 60));
    }

    #[test]
    fn peers_are_split_and_trimmed() {
        let c = Config::parse(r#"{"otherDronesUrls":" http://a/messenger, ,http://b:81/messenger "}"#).unwrap();
        assert_eq!(c.mesh_peers(), ["http://a/messenger", "http://b:81/messenger"]);
    }

    /// Posting to a peer's `/` makes it forward back to us, forever.
    #[test]
    fn a_peer_without_a_path_is_sent_to_messenger() {
        let c = Config::parse(r#"{"otherDronesUrls":"http://a,http://b:81/"}"#).unwrap();
        assert_eq!(c.mesh_peers(), ["http://a/messenger", "http://b:81/messenger"]);
    }

    #[test]
    fn broken_json_is_an_error_not_silent_defaults() {
        assert!(Config::parse("{\"portNumber\": }").is_err());
    }
}
