//! The HTTP interface, on the same paths as the Java server.
use crate::{
    archive::Archive,
    config::Config,
    forward::Forwarder,
    gps::Latest,
    model::{ClientData, Reply},
    protocol, recordings,
    store::Store,
};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path as UrlPath, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    serve::ListenerExt,
    Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

const MAX_BODY: usize = 16 * 1024 * 1024;
const SNAPSHOT_EVERY: usize = 10;

/// Limit for receiving and answering one request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

struct App {
    our_ip: String,
    peers: Vec<String>,
    lte_targets: Vec<String>,
    store: Mutex<Store>,
    archive: Archive,
    working_dir: PathBuf,
    drone_id: String,
    forwarder: Arc<Forwarder>,
    gps: Latest,
}

type Shared = State<Arc<App>>;

pub async fn serve(
    listener: tokio::net::TcpListener,
    config: &Config,
    working_dir: &Path,
    gps: Latest,
    forwarder: Arc<Forwarder>,
    request_timeout: Duration,
) -> std::io::Result<()> {
    let app = Arc::new(App {
        our_ip: config.actual_ip_address.clone(),
        peers: config.mesh_peers(),
        lte_targets: config.lte_drone_targets.clone(),
        store: Mutex::new(Store::new(&config.team_name, config.take_off_time)),
        archive: Archive::new(working_dir),
        working_dir: working_dir.into(),
        drone_id: recordings::drone_id(),
        forwarder,
        gps,
    });
    let router = Router::new()
        .route("/", get(root).post(upload))
        .route("/update", post(update))
        .route("/messenger", get(|| async { "OK" }).post(messenger))
        .route("/messenger/send", post(send))
        .route("/getBigDump", get(big_dump))
        .route("/getIncrementalDump", get(incremental_dump))
        .route("/api/drone-gps", get(drone_gps))
        .route("/recordings", get(list_recordings))
        .route("/recordings/{drone}/{*name}", get(recording))
        .route("/receive.py", get(|| async { include_str!("../../laptop/receive.py") }))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn(move |request: Request, next: Next| async move {
            tokio::time::timeout(request_timeout, next.run(request))
                .await
                .unwrap_or_else(|_| (StatusCode::REQUEST_TIMEOUT, [(header::CONNECTION, "close")]).into_response())
        }))
        .with_state(app);
    // A client that flies out of range never closes its connection. Probe idle
    // ones so they do not pile up until the process runs out of sockets.
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(30))
        .with_interval(Duration::from_secs(10))
        .with_retries(3);
    let listener = listener.tap_io(move |stream| {
        let _ = socket2::SockRef::from(&*stream).set_tcp_keepalive(&keepalive);
        let _ = stream.set_nodelay(true);
    });
    axum::serve(listener, router).await
}

/// Runs work that touches the disk without stalling the network thread.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, StatusCode> {
    tokio::task::spawn_blocking(work).await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

fn json_response(value: &Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], value.to_string()).into_response()
}

impl App {
    fn receive(&self, body: &str, client: &ClientData) -> Result<Reply, &'static str> {
        println!("[NODE {}] {} ({} bytes)", client.core.fox, client.core.ccmd.trim(), body.len());
        saved(self.archive.message("ClientData", client));
        let (reply, snapshot) = {
            let mut store = self.store.lock().unwrap();
            let before = store.total();
            let reply = protocol::handle(&mut store, client, &self.our_ip)?;
            let crossed = store.total() / SNAPSHOT_EVERY > before / SNAPSHOT_EVERY;
            (reply, crossed.then(|| store.snapshot()))
        };
        if let Some(snapshot) = snapshot {
            saved(self.archive.dump(&snapshot));
        }
        if reply.srep != Some("done") {
            saved(self.archive.message("ResponseDataObject", &reply));
        }
        Ok(reply)
    }

    /// Handles an upload; `relay` also passes it to the other drones.
    fn accept(&self, body: &[u8], relay: bool) -> Result<Reply, String> {
        let text = std::str::from_utf8(body).map_err(|e| e.to_string())?;
        let client: ClientData = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if relay {
            self.forwarder.to_all(text);
        }
        self.receive(text, &client).map_err(String::from)
    }
}

fn saved(result: std::io::Result<std::path::PathBuf>) {
    if let Err(e) = result {
        eprintln!("[FILE] cannot save: {e}");
    }
}

async fn node_upload(app: Arc<App>, body: Bytes, relay: bool) -> Result<Response, StatusCode> {
    let reply = blocking(move || {
        app.accept(&body, relay).unwrap_or_else(|e| {
            eprintln!("[NODE] upload rejected: {e}");
            Reply::default() // Without `srep` the node knows it failed.
        })
    })
    .await?;
    Ok(json_response(&json!({ "serv": reply })))
}

async fn upload(State(app): Shared, body: Bytes) -> Result<Response, StatusCode> {
    node_upload(app, body, true).await
}

async fn update(State(app): Shared, body: Bytes) -> Result<Response, StatusCode> {
    node_upload(app, body, false).await
}

fn ok_or_fail(what: &str, result: Result<(), String>) -> &'static str {
    match result {
        Ok(()) => "OK",
        Err(e) => {
            eprintln!("[{what}] {e}");
            "FAIL"
        }
    }
}

/// From another drone. Never forwarded again, or two drones would loop.
async fn messenger(State(app): Shared, body: Bytes) -> Result<&'static str, StatusCode> {
    blocking(move || {
        let gps = serde_json::from_slice::<Value>(&body).ok().filter(|m| {
            m["messageType"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("drone-gps")) && m["reading"].is_object()
        });
        if let Some(message) = gps {
            println!("[GPS RELAY] {}", message["reading"]);
            return "OK";
        }
        ok_or_fail("RELAY", app.accept(&body, false).map(drop))
    })
    .await
}

#[derive(Deserialize)]
struct Message {
    message: String,
    #[serde(default)]
    targets: Vec<Target>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    target_url_path: Option<String>,
}

/// Sends one message to the drones it names.
async fn send(State(app): Shared, body: Bytes) -> &'static str {
    let result = serde_json::from_slice::<Message>(&body).map_err(|e| e.to_string()).map(|m| {
        app.forwarder.to_lte(&lte_targets(&m.targets, &app.peers, &app.lte_targets), &m.message);
        for url in m.targets.iter().filter_map(|t| non_blank(&t.target_url_path)) {
            app.forwarder.to_mesh(url, &m.message);
        }
    });
    ok_or_fail("SEND", result)
}

fn non_blank(text: &Option<String>) -> Option<&str> {
    text.as_deref().map(str::trim).filter(|t| !t.is_empty())
}

/// A target's id, else the configured LTE id at the position its URL has in
/// `otherDronesUrls`. If nothing matches, all configured ids.
fn lte_targets(targets: &[Target], peers: &[String], configured: &[String]) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for target in targets {
        let by_url = || {
            let url = non_blank(&target.target_url_path)?;
            configured.get(peers.iter().position(|p| p == url)?).map(String::as_str)
        };
        if let Some(id) = non_blank(&target.id).or_else(by_url) {
            if !found.iter().any(|f| f == id) {
                found.push(id.to_string());
            }
        }
    }
    if found.is_empty() { configured.to_vec() } else { found }
}

async fn root(State(app): Shared, headers: HeaderMap) -> Result<Response, StatusCode> {
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).unwrap_or("");
    if accept.contains("application/json") {
        return big_dump(State(app)).await;
    }
    let total = app.store.lock().unwrap().total();
    Ok(Html(format!(
        "<!doctype html><title>Drone server</title><h1>Drone server running</h1><p>{total} samples stored. \
         <a href=\"/getBigDump\">All data</a>, <a href=\"/api/drone-gps\">drone GPS</a></p>"
    ))
    .into_response())
}

async fn big_dump(state: Shared) -> Result<Response, StatusCode> {
    dump(state, Store::dump).await
}

async fn incremental_dump(state: Shared) -> Result<Response, StatusCode> {
    dump(state, Store::take_increment).await
}

async fn dump(State(app): Shared, take: fn(&mut Store, i64) -> Value) -> Result<Response, StatusCode> {
    blocking(move || {
        let value = take(&mut app.store.lock().unwrap(), crate::now_ms());
        saved(app.archive.dump(&value));
        json_response(&value)
    })
    .await
}

async fn list_recordings(State(app): Shared) -> Result<Response, StatusCode> {
    blocking(move || json_response(&json!(recordings::list(&app.working_dir, &app.drone_id, crate::now_ms())))).await
}

async fn recording(
    State(app): Shared,
    UrlPath((drone, name)): UrlPath<(String, String)>,
) -> Result<Vec<u8>, StatusCode> {
    let path = recordings::path(&app.working_dir, &name).filter(|_| drone == app.drone_id).ok_or(StatusCode::NOT_FOUND)?;
    blocking(move || std::fs::read(path)).await?.map_err(|_| StatusCode::NOT_FOUND)
}

async fn drone_gps(State(app): Shared) -> Response {
    match &*app.gps.lock().unwrap() {
        Some(reading) => json_response(&json!(reading)),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lte_targets_come_from_id_then_url_then_config() {
        let target = |id: &str, url: &str| Target { id: Some(id.into()), target_url_path: Some(url.into()) };
        let peers = ["http://a/messenger".to_string(), "http://b/messenger".to_string()];
        let ids = ["drone_2".to_string(), "drone_3".to_string()];
        let resolve = |t: &[Target]| lte_targets(t, &peers, &ids);
        assert_eq!(resolve(&[target("drone_9", "http://a/messenger")]), ["drone_9"]);
        assert_eq!(resolve(&[target("", "http://b/messenger"), target(" ", "http://b/messenger")]), ["drone_3"]);
        assert_eq!(resolve(&[target("", "http://elsewhere")]), ids);
        assert_eq!(resolve(&[]), ids);
    }
}
