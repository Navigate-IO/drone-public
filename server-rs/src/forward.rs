//! Sends data on to the other drones, over the mesh and through the LTE bridge.
use crate::config::Config;
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{
        mpsc::{sync_channel, Receiver, SyncSender},
        Arc, Mutex,
    },
    time::Duration,
};

/// Pause before trying a drone again.
pub const RETRY: Duration = Duration::from_secs(5);
const QUEUE: usize = 200;
/// Tries for a peer that answers but keeps failing. An unreachable peer is
/// retried until it comes back.
const MAX_SERVER_ERRORS: u32 = 10;
/// Where received data goes on the other drone; it stores without forwarding.
const ENDPOINT: &str = "/messenger";

struct LteJob {
    path: &'static str,
    body: String,
}

#[derive(Serialize)]
struct LteBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<&'a str>,
    payload: &'a str,
    endpoint: &'static str,
}

/// Every mesh peer has its own queue and thread, so one that is out of range
/// holds up nobody else.
pub struct Forwarder {
    peers: Vec<String>,
    lte_targets: Vec<String>,
    queues: Mutex<HashMap<String, SyncSender<Arc<str>>>>,
    lte: SyncSender<LteJob>,
    retry: Duration,
}

impl Forwarder {
    pub fn new(peers: Vec<String>, lte_url: &str, lte_targets: Vec<String>, retry: Duration) -> Self {
        let (lte, jobs) = sync_channel(QUEUE);
        let base = lte_url.trim_end_matches('/').to_string();
        std::thread::spawn(move || lte_worker(base, jobs));
        Forwarder { peers, lte_targets, queues: Mutex::default(), lte, retry }
    }

    pub fn from_config(config: &Config, retry: Duration) -> Arc<Self> {
        Arc::new(Self::new(config.mesh_peers(), &config.lte_bridge_url, config.lte_drone_targets.clone(), retry))
    }

    /// Queue for every mesh peer and for LTE.
    pub fn to_all(&self, body: &str) {
        let shared: Arc<str> = body.into();
        for url in &self.peers {
            self.queue(url, shared.clone());
        }
        self.to_lte(&self.lte_targets, body);
    }

    pub fn to_mesh(&self, url: &str, body: &str) {
        self.queue(url, body.into());
    }

    /// No targets means every drone the broker knows.
    pub fn to_lte(&self, targets: &[String], body: &str) {
        let send = |path, target| {
            let body = serde_json::to_string(&LteBody { target, payload: body, endpoint: ENDPOINT }).unwrap();
            if self.lte.try_send(LteJob { path, body }).is_err() {
                eprintln!("[LTE] queue full, message dropped");
            }
        };
        if targets.is_empty() {
            send("/lte/broadcast", None);
        }
        for target in targets {
            send("/lte/send", Some(target.as_str()));
        }
    }

    fn queue(&self, url: &str, body: Arc<str>) {
        let mut queues = self.queues.lock().unwrap();
        let sender = queues.entry(url.to_string()).or_insert_with(|| {
            let (sender, bodies) = sync_channel(QUEUE);
            let (url, retry) = (url.to_string(), self.retry);
            std::thread::spawn(move || mesh_worker(url, bodies, retry));
            sender
        });
        if sender.try_send(body).is_err() {
            eprintln!("[MESH] queue for {url} full, message dropped");
        }
    }
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(timeout.min(Duration::from_secs(5))))
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .max_idle_connections(0) // A kept connection goes stale when a drone flies off.
        .build()
        .into()
}

fn mesh_worker(url: String, bodies: Receiver<Arc<str>>, retry: Duration) {
    // Long enough for a large upload at the slowest HaLow rate.
    let agent = agent(Duration::from_secs(60));
    let mut reachable = true;
    for body in bodies {
        let mut server_errors = 0;
        loop {
            match agent.post(&url).header("Content-Type", "text/plain").send(body.as_bytes()) {
                Ok(response) => {
                    if !reachable {
                        println!("[MESH] {url} is back");
                        reachable = true;
                    }
                    let status = response.status().as_u16();
                    if response.status().is_success() {
                        break;
                    }
                    server_errors += 1;
                    let rejected = (400..500).contains(&status) && status != 429;
                    if rejected || server_errors >= MAX_SERVER_ERRORS {
                        eprintln!("[MESH] {url} answered {status}, message dropped");
                        break;
                    }
                }
                Err(e) if reachable => {
                    eprintln!("[MESH] {url} unreachable, retrying: {e}");
                    reachable = false;
                }
                Err(_) => {}
            }
            std::thread::sleep(retry);
        }
    }
}

/// The bridge runs on this Pi and queues for itself, so no retries here.
fn lte_worker(base: String, jobs: Receiver<LteJob>) {
    let agent = agent(Duration::from_secs(2));
    let mut working = true;
    for job in jobs {
        let result = agent
            .post(format!("{base}{}", job.path))
            .header("Content-Type", "application/json")
            .send(job.body.as_bytes());
        let error = match result {
            Ok(r) if r.status().is_success() => None,
            Ok(r) => Some(format!("status {}", r.status())),
            Err(e) => Some(e.to_string()),
        };
        if let (Some(e), true) = (&error, working) {
            eprintln!("[LTE] bridge not accepting messages: {e}");
        }
        working = error.is_none();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::{Read, Write}, net::TcpListener, sync::mpsc::{channel, Receiver}};

    /// Minimal HTTP server: records (path, body), answers with each status in turn.
    fn peer(listener: TcpListener, statuses: Vec<u16>) -> Receiver<(String, String)> {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for (i, stream) in listener.incoming().enumerate() {
                let mut stream = stream.unwrap();
                let (mut buf, mut chunk) = (Vec::new(), [0; 4096]);
                let (path, body) = loop {
                    let n = stream.read(&mut chunk).unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let len: usize = head.to_lowercase().split("content-length: ").nth(1).unwrap().lines().next().unwrap().parse().unwrap();
                        if body.len() >= len {
                            break (head.split(' ').nth(1).unwrap().to_string(), body.to_string());
                        }
                    }
                    assert!(n > 0, "request ended early: {text}");
                };
                let status = statuses.get(i).copied().unwrap_or(200);
                write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                tx.send((path, body)).unwrap();
            }
        });
        rx
    }
    fn listen() -> (TcpListener, String) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        (l, url)
    }
    fn next(rx: &Receiver<(String, String)>) -> (String, String) { rx.recv_timeout(Duration::from_secs(3)).expect("no request") }
    fn quiet(rx: &Receiver<(String, String)>) { assert!(rx.recv_timeout(Duration::from_millis(200)).is_err()) }
    const SOON: Duration = Duration::from_millis(50);

    #[test]
    fn sends_the_body_to_mesh_and_lte() {
        let ((a, a_url), (b, b_url)) = (listen(), listen());
        let (mesh, lte) = (peer(a, vec![]), peer(b, vec![]));
        Forwarder::new(vec![format!("{a_url}/messenger")], &b_url, vec!["drone_2".into()], SOON).to_all("{\"a\":\"é\"}");
        assert_eq!(next(&mesh), ("/messenger".into(), "{\"a\":\"é\"}".into()));
        let (path, body) = next(&lte);
        assert_eq!(path, "/lte/send");
        assert_eq!(serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"target": "drone_2", "payload": "{\"a\":\"é\"}", "endpoint": "/messenger"}));
    }

    #[test]
    fn no_lte_targets_means_broadcast() {
        let (b, url) = listen();
        let lte = peer(b, vec![]);
        Forwarder::new(vec![], &url, vec![], SOON).to_all("x");
        assert_eq!(next(&lte), ("/lte/broadcast".into(), r#"{"payload":"x","endpoint":"/messenger"}"#.into()));
    }

    #[test]
    fn retries_a_busy_peer_in_order_but_not_a_rejection() {
        let (a, url) = listen();
        let mesh = peer(a, vec![503, 429, 200, 400, 200]);
        let f = Forwarder::new(vec![url], "http://127.0.0.1:1", vec![], SOON);
        ["one", "two", "three"].iter().for_each(|m| f.to_all(m));
        let bodies: Vec<_> = (0..5).map(|_| next(&mesh).1).collect();
        assert_eq!(bodies, ["one", "one", "one", "two", "three"]);
        quiet(&mesh);
    }

    #[test]
    fn delivers_once_an_unreachable_peer_comes_back() {
        let (a, url) = listen();
        let addr = a.local_addr().unwrap();
        drop(a);
        let f = Forwarder::new(vec![url], "http://127.0.0.1:1", vec![], SOON);
        f.to_all("late");
        std::thread::sleep(Duration::from_millis(150));
        let mesh = peer(TcpListener::bind(addr).unwrap(), vec![]);
        assert_eq!(next(&mesh).1, "late");
    }

    /// In Java one dead peer ends up holding all five sender threads.
    #[test]
    fn a_dead_peer_does_not_hold_up_a_live_one() {
        let ((dead, dead_url), (live, live_url)) = (listen(), listen());
        let mesh = peer(live, vec![]);
        let f = Forwarder::new(vec![dead_url, live_url], "http://127.0.0.1:1", vec![], SOON);
        for i in 0..20 { f.to_all(&i.to_string()); }
        for i in 0..20 { assert_eq!(next(&mesh).1, i.to_string()); }
        drop(dead);
    }

    #[test]
    fn a_full_queue_drops_instead_of_blocking() {
        let (_never_answers, url) = listen();
        let f = Forwarder::new(vec![url], "http://127.0.0.1:1", vec![], SOON);
        for _ in 0..1000 { f.to_all("x"); }
    }
}
