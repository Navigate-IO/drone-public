//! Reads the drone's GPS receiver, logs it and hands it on for relaying.
use crate::nmea::{GpsReading, Parser, CSV_HEADER};
use serialport::SerialPort;
use std::{
    fs::OpenOptions,
    io::{ErrorKind, Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub type Latest = Arc<Mutex<Option<GpsReading>>>;

pub struct Settings {
    pub device: String,
    pub baud: u32,
    pub auto_scan: bool,
    pub publish_every: Duration,
    pub reconnect_after: Duration,
    /// A port that sends nothing usable for this long is treated as lost.
    pub silence_limit: Duration,
    pub log_file: PathBuf,
}

const COMMON_PORTS: [&str; 5] = ["/dev/ttyUSB0", "/dev/ttyACM0", "/dev/serial0", "/dev/ttyAMA0", "/dev/ttyS0"];
const PROBE_TIME: Duration = Duration::from_secs(3);
const MAX_LINE: usize = 1024;

/// Runs forever; `publish` gets the relay message for the other drones.
pub fn run(s: Settings, latest: Latest, mut publish: impl FnMut(String)) {
    let mut last_publish: Option<Instant> = None;
    let mut on_reading = |reading: GpsReading| {
        *latest.lock().unwrap() = Some(reading.clone());
        if last_publish.is_some_and(|t| t.elapsed() < s.publish_every) {
            return;
        }
        last_publish = Some(Instant::now());
        println!("[GPS] {}", reading.csv());
        if let Err(e) = append_log(&s.log_file, &reading) {
            eprintln!("[GPS] cannot write {}: {e}", s.log_file.display());
        }
        publish(serde_json::json!({"messageType": "drone-gps", "reading": reading}).to_string());
    };
    let mut reported = "";
    loop {
        let status = match open(&s) {
            Ok((path, port)) => {
                println!("[GPS] reading {path} at {} baud", s.baud);
                let mut lines = Lines::new(port);
                let mut parser = Parser::default();
                let mut heard = Instant::now();
                let reason = loop {
                    match lines.next() {
                        Ok(line) => {
                            for reading in parser.feed(&line, crate::now_ms()) {
                                heard = Instant::now();
                                reported = "";
                                on_reading(reading);
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::TimedOut => {}
                        Err(e) => break e.to_string(),
                    }
                    if heard.elapsed() > s.silence_limit {
                        break format!("no valid sentence for {:?}", s.silence_limit);
                    }
                };
                if reported != "READ_ERROR" {
                    eprintln!("[GPS] lost {path}: {reason}");
                }
                "READ_ERROR"
            }
            Err(reason) => {
                if reported != "NO_SENSOR" {
                    eprintln!("[GPS] no receiver, retrying: {reason}");
                }
                "NO_SENSOR"
            }
        };
        // Report a problem once, not on every retry.
        if reported != status {
            reported = status;
            *latest.lock().unwrap() = Some(GpsReading::placeholder(status, crate::now_ms()));
        }
        std::thread::sleep(s.reconnect_after);
    }
}

fn open_port(path: &str, baud: u32) -> Result<Box<dyn SerialPort>, String> {
    serialport::new(path, baud).timeout(Duration::from_millis(250)).open().map_err(|e| format!("{path}: {e}"))
}

/// The GPS port and its path, or why there is none.
fn open(s: &Settings) -> Result<(String, Box<dyn SerialPort>), String> {
    if !s.auto_scan {
        return open_port(&s.device, s.baud).map(|p| (s.device.clone(), p));
    }
    let mut candidates = vec![s.device.clone()];
    candidates.extend(COMMON_PORTS.map(String::from));
    // Other USB adapters, e.g. ttyUSB1 after a replug.
    let mut plugged: Vec<_> = std::fs::read_dir("/dev")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().display().to_string())
        .filter(|p| p.starts_with("/dev/ttyUSB") || p.starts_with("/dev/ttyACM"))
        .collect();
    plugged.sort();
    for path in plugged {
        if !candidates.contains(&path) {
            candidates.push(path);
        }
    }
    let mut problems = vec![];
    for path in candidates {
        match open_port(&path, s.baud).and_then(|port| probe(&path, port)) {
            Ok(port) => return Ok((path, port)),
            Err(e) => problems.push(e),
        }
    }
    Err(problems.join("; "))
}

/// Gives the port back if it sends a valid GPS sentence in time.
fn probe(path: &str, port: Box<dyn SerialPort>) -> Result<Box<dyn SerialPort>, String> {
    let mut lines = Lines::new(port);
    let started = Instant::now();
    while started.elapsed() < PROBE_TIME {
        match lines.next() {
            Ok(line) if !Parser::default().feed(&line, 0).is_empty() => return Ok(lines.port),
            Err(e) if e.kind() != ErrorKind::TimedOut => return Err(format!("{path}: {e}")),
            _ => {}
        }
    }
    Err(format!("{path}: no GPS sentences at this baud rate"))
}

struct Lines {
    port: Box<dyn SerialPort>,
    pending: Vec<u8>,
}

impl Lines {
    fn new(port: Box<dyn SerialPort>) -> Self {
        Lines { port, pending: vec![] }
    }

    /// The next full line, or `TimedOut` when none has arrived yet.
    fn next(&mut self) -> std::io::Result<String> {
        loop {
            if let Some(end) = self.pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=end).collect();
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
            if self.pending.len() > MAX_LINE {
                self.pending.clear(); // Not NMEA, or the wrong baud rate.
                return Err(ErrorKind::TimedOut.into());
            }
            let mut chunk = [0; 256];
            match self.port.read(&mut chunk)? {
                0 => return Err(ErrorKind::UnexpectedEof.into()),
                n => self.pending.extend_from_slice(&chunk[..n]),
            }
        }
    }
}

fn append_log(path: &PathBuf, reading: &GpsReading) -> std::io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    let mut text = reading.csv() + "\n";
    if file.metadata()?.len() == 0 {
        text = format!("{CSV_HEADER}\n{text}");
    }
    file.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serialport::{SerialPort, TTYPort};
    use std::{io::Write, sync::mpsc, time::Instant};

    const RMC: &[u8] = b"$GNRMC,053301.000,A,3856.6996,N,07724.2872,W,0.51,26.04,100126,,,A*57\r\n";

    struct Rig { latest: Latest, published: mpsc::Receiver<String>, log: PathBuf }
    fn start(name: &str, device: String, auto_scan: bool, publish_ms: u64) -> Rig {
        let log = std::env::temp_dir().join(format!("drone-gps-{}-{name}.csv", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let (tx, published) = mpsc::channel();
        let latest = Latest::default();
        let s = Settings {
            device, baud: 9600, auto_scan, publish_every: Duration::from_millis(publish_ms),
            reconnect_after: Duration::from_millis(50), silence_limit: Duration::from_millis(400), log_file: log.clone(),
        };
        let l = latest.clone();
        std::thread::spawn(move || run(s, l, move |m| { let _ = tx.send(m); }));
        Rig { latest, published, log }
    }
    fn wait_for(latest: &Latest, ok: impl Fn(&GpsReading) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !latest.lock().unwrap().as_ref().is_some_and(&ok) {
            assert!(Instant::now() < end, "timed out, latest = {:?}", latest.lock().unwrap());
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn pty() -> (TTYPort, TTYPort, String) {
        let (master, slave) = TTYPort::pair().unwrap();
        let name = slave.name().unwrap();
        (master, slave, name)
    }

    #[test]
    fn publishes_the_first_reading_then_waits_for_the_interval() {
        let (mut master, _slave, name) = pty();
        let rig = start("publish", name, false, 60_000);
        std::thread::sleep(Duration::from_millis(100));
        master.write_all(&RMC[..30]).unwrap(); // split across reads
        std::thread::sleep(Duration::from_millis(50));
        master.write_all(&RMC[30..]).unwrap();
        master.write_all(RMC).unwrap();
        wait_for(&rig.latest, |r| r.latitude.is_some());
        let v: serde_json::Value = serde_json::from_str(&rig.published.recv_timeout(Duration::from_secs(2)).unwrap()).unwrap();
        assert_eq!(v["messageType"], "drone-gps");
        assert_eq!(v["reading"]["speed"], 0.51);
        assert!(rig.published.recv_timeout(Duration::from_millis(200)).is_err());
        let log = std::fs::read_to_string(&rig.log).unwrap();
        let _ = std::fs::remove_file(&rig.log);
        assert!(log.starts_with("localTimestamp,utcTimestamp,utcDate,utcTime,latitude,"));
        assert_eq!(log.lines().count(), 2);
    }

    #[test]
    fn missing_port_reports_no_sensor() {
        let rig = start("missing", "/dev/does-not-exist".into(), false, 1);
        wait_for(&rig.latest, |r| r.utc_time.as_deref() == Some("NO_SENSOR"));
        assert!(rig.published.try_recv().is_err(), "placeholders are not relayed");
    }

    #[test]
    fn says_why_a_port_cannot_be_used() {
        let s = |device: &str| Settings {
            device: device.into(), baud: 9600, auto_scan: false, publish_every: Duration::ZERO,
            reconnect_after: Duration::ZERO, silence_limit: Duration::ZERO, log_file: "".into(),
        };
        assert!(open(&s("/dev/does-not-exist")).err().unwrap().contains("No such file"));
        assert!(open(&s("/dev/null")).err().unwrap().contains("/dev/null"));
    }

    #[test]
    fn silent_port_is_reported_then_recovers() {
        let (mut master, _slave, name) = pty();
        let rig = start("silent", name, false, 60_000);
        wait_for(&rig.latest, |r| r.utc_time.as_deref() == Some("READ_ERROR"));
        for _ in 0..20 {
            let _ = master.write_all(RMC);
            std::thread::sleep(Duration::from_millis(20));
        }
        wait_for(&rig.latest, |r| r.latitude.is_some());
        let _ = std::fs::remove_file(&rig.log);
    }

    #[test]
    fn auto_scan_accepts_a_port_that_speaks_nmea() {
        let (mut master, _slave, name) = pty();
        let rig = start("scan", name, true, 60_000);
        for _ in 0..50 {
            let _ = master.write_all(RMC);
            std::thread::sleep(Duration::from_millis(20));
        }
        wait_for(&rig.latest, |r| r.latitude.is_some());
        let _ = std::fs::remove_file(&rig.log);
    }
}
