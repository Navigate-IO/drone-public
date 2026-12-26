//! Drives the HTTP server over real sockets, as ground nodes and drones do.
use drone_server::{config::Config, forward::Forwarder, gps::Latest, http, nmea::GpsReading};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

struct Drone { addr: SocketAddr, dir: PathBuf, gps: Latest }
impl Drop for Drone {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); }
}

fn drone(config: Value) -> Drone { drone_with_timeout(config, Duration::from_secs(20)) }

fn drone_with_timeout(config: Value, timeout: Duration) -> Drone {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!("drone-http-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let mut c = json!({"takeOffTime": 7, "lteBridgeUrl": "http://127.0.0.1:1"});
    c.as_object_mut().unwrap().extend(config.as_object().unwrap().clone());
    let config = Config::parse(&c.to_string()).unwrap();
    let gps = Latest::default();
    let (tx, rx) = std::sync::mpsc::channel();
    let (g, d) = (gps.clone(), dir.clone());
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(l.local_addr().unwrap()).unwrap();
            let f = Forwarder::from_config(&config, Duration::from_millis(50));
            http::serve(l, &config, &d, g, f, timeout).await.unwrap();
        })
    });
    Drone { addr: rx.recv().unwrap(), dir, gps }
}

impl Drone {
    fn url(&self, path: &str) -> String { format!("http://{}{path}", self.addr) }
    fn call(&self, method: &str, path: &str, kind: &str, accept: &str, body: &str) -> (u16, String, String) {
        let a: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(5))).build().into();
        let r = ureq::http::Request::builder().method(method).uri(self.url(path)).header("Content-Type", kind).header("Accept", accept);
        let mut r = if method == "GET" { a.run(r.body(()).unwrap()) } else { a.run(r.body(body.to_string()).unwrap()) }.unwrap();
        let kind = r.headers().get("content-type").map_or("", |v| v.to_str().unwrap()).to_string();
        (r.status().as_u16(), kind, r.body_mut().read_to_string().unwrap())
    }
    fn post(&self, path: &str, body: &Value) -> Value {
        let (status, kind, text) = self.call("POST", path, "application/json", "*/*", &body.to_string());
        assert_eq!((status, kind.starts_with("application/json")), (200, true), "{text}");
        serde_json::from_str(&text).unwrap()
    }
    fn get(&self, path: &str) -> Value { serde_json::from_str(&self.call("GET", path, "", "application/json", "").2).unwrap() }
    fn relay(&self, body: &str) -> String { self.call("POST", "/messenger", "text/plain", "*/*", body).2 }
}

fn rval(fox: i64, times: &[i64]) -> Value {
    let dump: Vec<_> = times.iter().map(|t| json!({"rts": t, "t": 21.5, "lat": 38.9})).collect();
    json!({"core": {"ccmd": "rval", "fox": fox, "fts": 1, "ftso": times[0], "ftsr": times[times.len() - 1], "elev": 121.3},
           "data": {"fox": fox, "dlen": times.len(), "dump": dump}})
}
fn eventually(what: &str, ok: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(4);
    while !ok() { assert!(Instant::now() < end, "never happened: {what}"); std::thread::sleep(Duration::from_millis(20)); }
}

#[test]
fn a_full_ground_node_exchange() {
    let d = drone(json!({"actualIpAddress": "10.1.1.1"}));
    let hi = json!({"core": {"ccmd": "hi", "fox": 4, "fts": 2000, "ftso": 1000, "ftsr": 1060, "elev": 89.6}});
    assert_eq!(d.post("/", &hi), json!({"serv": {"srep": "sval", "sip": "10.1.1.1", "sts": 2000, "stsb": 1000, "stse": 1060}}));
    assert_eq!(d.post("/", &rval(4, &[1000, 1060]))["serv"]["srep"], "buby");
    assert_eq!(d.post("/", &json!({"core": {"ccmd": "bye", "fox": 4}})), json!({"serv": {"srep": "done", "sts": 0, "stsb": 0, "stse": 0}}));
    let dump = d.get("/getBigDump");
    assert_eq!(dump["totalSampleCount"], 2);
    assert_eq!(dump["collectData"][0]["data"][0], json!({"ts": 1000, "t": 21.5, "lat": 38.9}));
    let saved = |p: &str| std::fs::read_dir(d.dir.join("Output/messages")).unwrap()
        .filter(|f| f.as_ref().unwrap().file_name().to_str().unwrap().starts_with(p)).count();
    assert_eq!((saved("com.drone.data.ClientData_"), saved("com.drone.data.ResponseDataObject_")), (3, 2));
}

/// The firmware looks for `srep`; the status has always been 200.
#[test]
fn an_unreadable_upload_gets_an_empty_reply() {
    let d = drone(json!({}));
    for body in ["garbage", "{}", ""] {
        let (status, _, text) = d.call("POST", "/", "application/json", "*/*", body);
        assert_eq!((status, text.as_str()), (200, r#"{"serv":{"sts":0,"stsb":0,"stse":0}}"#));
    }
}

#[test]
fn incremental_dump_empties_itself() {
    let d = drone(json!({}));
    d.post("/update", &rval(4, &[1000]));
    assert_eq!(d.get("/getIncrementalDump")["collectData"].as_array().unwrap().len(), 1);
    assert_eq!(d.get("/getIncrementalDump")["collectData"], json!([]));
}

#[test]
fn uploads_reach_the_other_drone_exactly_once() {
    let b = drone(json!({}));
    // No path on purpose: this is the setup that used to loop.
    let a = drone(json!({"otherDronesUrls": b.url("")}));
    a.post("/", &rval(4, &[1000, 1060]));
    eventually("relay", || b.get("/getBigDump")["totalSampleCount"] == 2);
    a.post("/update", &rval(5, &[1]));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(b.get("/getBigDump")["foundCount"], 1, "/update must not forward");
}

#[test]
fn unreadable_uploads_are_not_forwarded() {
    let b = drone(json!({}));
    let a = drone(json!({"otherDronesUrls": b.url("/")}));
    a.call("POST", "/", "application/json", "*/*", "garbage");
    a.post("/", &rval(4, &[1]));
    eventually("relay", || b.get("/getBigDump")["totalSampleCount"] == 1);
}

#[test]
fn messenger_accepts_data_and_gps_from_other_drones() {
    let d = drone(json!({}));
    assert_eq!(d.relay(&rval(4, &[1]).to_string()), "OK");
    assert_eq!(d.relay(r#"{"messageType":"DRONE-GPS","reading":{"latitude":1.5}}"#), "OK");
    assert_eq!(d.relay("garbage"), "FAIL");
    assert_eq!(d.call("GET", "/messenger", "", "*/*", "").2, "OK");
    assert_eq!(d.get("/getBigDump")["totalSampleCount"], 1);
}

#[test]
fn messenger_send_delivers_to_the_named_targets() {
    let (a, b) = (drone(json!({})), drone(json!({})));
    let m = json!({"sequenceId": "1", "messageId": "2", "message": rval(4, &[1]).to_string(), "senderInfo": {"id": "", "senderUrlPath": ""},
                   "targets": [{"id": "", "targetUrlPath": b.url("/messenger")}]});
    assert_eq!(a.call("POST", "/messenger/send", "application/json", "*/*", &m.to_string()).2, "OK");
    eventually("delivery", || b.get("/getBigDump")["totalSampleCount"] == 1);
    assert_eq!(a.call("POST", "/messenger/send", "application/json", "*/*", "{").2, "FAIL");
}

#[test]
fn drone_gps_is_204_until_there_is_a_reading() {
    let d = drone(json!({}));
    assert_eq!(d.call("GET", "/api/drone-gps", "", "*/*", "").0, 204);
    *d.gps.lock().unwrap() = Some(GpsReading::placeholder("NO_SENSOR", 3));
    assert_eq!(d.get("/api/drone-gps")["utcTime"], "NO_SENSOR");
}

#[test]
fn root_serves_a_page_or_the_dump() {
    let d = drone(json!({}));
    let (status, kind, page) = d.call("GET", "/", "", "text/html,*/*", "");
    assert_eq!((status, kind.starts_with("text/html")), (200, true), "{page}");
    assert_eq!(d.get("/")["team"], "NavigateIO");
}

#[test]
fn a_snapshot_is_saved_every_ten_samples() {
    let d = drone(json!({}));
    let snapshots = || std::fs::read_dir(d.dir.join("Output")).map_or(0, |r| r.filter(|e| e.as_ref().unwrap().file_name() != "messages").count());
    d.post("/", &rval(4, &(0..9).collect::<Vec<_>>()));
    assert_eq!(snapshots(), 0);
    d.post("/", &rval(4, &(9..30).collect::<Vec<_>>()));
    assert_eq!(snapshots(), 1);
    d.post("/", &rval(4, &(9..30).collect::<Vec<_>>()));
    assert_eq!(snapshots(), 1);
    assert_eq!(d.get("/getBigDump")["sortieCount"], 1, "a snapshot is not a sortie");
}

#[test]
fn a_node_that_vanishes_mid_upload_is_cut_off_and_blocks_nobody() {
    let d = drone_with_timeout(json!({}), Duration::from_millis(500));
    let mut stalled: Vec<_> = (0..50).map(|_| {
        let mut s = TcpStream::connect(d.addr).unwrap();
        s.write_all(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 5000\r\n\r\n{\"core\":").unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s
    }).collect();
    let start = Instant::now();
    d.post("/", &rval(4, &[1]));
    assert!(start.elapsed() < Duration::from_millis(400));
    let mut reply = [0; 12];
    stalled[0].read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"HTTP/1.1 408");
}

#[test]
fn a_large_upload_fits() {
    let d = drone(json!({}));
    assert_eq!(d.post("/", &rval(4, &(0..60_000).collect::<Vec<_>>()))["serv"]["srep"], "buby");
}

#[test]
fn a_laptop_can_list_and_fetch_the_recordings() {
    let d = drone(json!({}));
    assert_eq!(d.get("/recordings")["quietSeconds"], Value::Null);
    d.post("/", &rval(4, &[1000]));
    std::fs::write(d.dir.join("drone_gps_log.txt"), "gps").unwrap();
    std::fs::create_dir_all(d.dir.join("Output/reports")).unwrap();
    std::fs::write(d.dir.join("Output/reports/a.html"), "report").unwrap();

    let list = d.get("/recordings");
    let names: Vec<_> = list["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    // The server's own replies are not data, so they are left out.
    assert_eq!((names.len(), names[0], names[2]), (3, "drone_gps_log.txt", "reports/a.html"));
    assert!(names[1].starts_with("messages/com.drone.data.ClientData_"));
    assert!(list["quietSeconds"].as_i64().unwrap() < 5);

    let id = list["drone"].as_str().unwrap();
    let text = d.call("GET", &format!("/recordings/{id}/{}", names[1]), "", "*/*", "").2;
    assert_eq!(text.len() as u64, list["files"][1]["size"].as_u64().unwrap());
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["data"]["dump"][0]["ts"], 1000);
}

#[test]
fn only_this_drones_recordings_can_be_fetched() {
    let d = drone(json!({}));
    std::fs::write(d.dir.join("drone_gps_log.txt"), "gps").unwrap();
    std::fs::write(d.dir.join("secret"), "x").unwrap();
    let id = d.get("/recordings")["drone"].as_str().unwrap().to_string();
    let status = |path: String| d.call("GET", &path, "", "*/*", "").0;
    assert_eq!(status(format!("/recordings/{id}/drone_gps_log.txt")), 200);
    // Every drone has the same address, so the laptop may have switched to another one.
    assert_eq!(status("/recordings/other/drone_gps_log.txt".into()), 404);
    for path in ["secret", "messages/..%2F..%2Fsecret", "%2Fetc%2Fpasswd", "messages/a/b", "messages"] {
        assert_eq!(status(format!("/recordings/{id}/{path}")), 404, "{path}");
    }
}

#[test]
fn the_laptop_program_comes_from_the_drone() {
    assert!(drone(json!({})).call("GET", "/receive.py", "", "*/*", "").2.starts_with("#!/usr/bin/env python3"));
}
