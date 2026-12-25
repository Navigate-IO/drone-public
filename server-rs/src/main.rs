use drone_server::{
    config::Config,
    forward::{self, Forwarder},
    gps, http,
};
use std::{net::SocketAddr, path::Path, process::ExitCode, time::Duration};
use tokio::signal::unix::{signal, SignalKind};

fn main() -> ExitCode {
    let path = std::env::args().nth(1).unwrap_or_else(|| "server_config.json".into());
    match Config::load(&path).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("drone-server: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(config: Config) -> Result<(), String> {
    let address: SocketAddr = format!("{}:{}", config.ip_address, config.port_number)
        .parse()
        .map_err(|e| format!("ipAddress {}: {e}", config.ip_address))?;
    println!("drone-server {} for team {} on {address}", env!("CARGO_PKG_VERSION"), config.team_name);
    println!("Mesh peers: {:?}", config.mesh_peers());
    match config.lte_drone_targets.as_slice() {
        [] => println!("LTE targets: none set, broadcasting to every drone"),
        targets => println!("LTE targets: {targets:?}"),
    }

    let forwarder = Forwarder::from_config(&config, forward::RETRY);
    let latest = gps::Latest::default();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let listener =
            tokio::net::TcpListener::bind(address).await.map_err(|e| format!("cannot listen on {address}: {e}"))?;
        let settings = gps::Settings {
            device: config.drone_gps_serial_device.clone(),
            baud: config.drone_gps_baud_rate,
            auto_scan: config.drone_gps_auto_port_scan,
            publish_every: Duration::from_secs(config.drone_gps_publish_interval_seconds as u64),
            reconnect_after: Duration::from_secs(15),
            silence_limit: Duration::from_secs(15),
            log_file: "drone_gps_log.txt".into(),
        };
        let (gps_latest, relay) = (latest.clone(), forwarder.clone());
        std::thread::spawn(move || gps::run(settings, gps_latest, move |message| relay.to_all(&message)));

        let mut terminate = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
        tokio::select! {
            result = http::serve(listener, &config, Path::new("."), latest, forwarder, http::REQUEST_TIMEOUT) =>
                result.map_err(|e| e.to_string()),
            _ = terminate.recv() => Ok(()),
            _ = tokio::signal::ctrl_c() => Ok(()),
        }
    })?;
    println!("Stopped");
    // Do not wait for sender threads that may be stuck on an unreachable drone.
    std::process::exit(0)
}
