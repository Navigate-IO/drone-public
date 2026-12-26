//! What this drone has recorded, for the laptop program in `../laptop`.
use serde::Serialize;
use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const GPS_LOG: &str = "drone_gps_log.txt";
/// Under `Output/`. The image links `reports` to its test reports.
const FOLDERS: [&str; 2] = ["messages", "reports"];

#[derive(Serialize)]
pub struct Recording {
    name: String,
    size: u64,
    /// Milliseconds since 1970.
    modified: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct List<'a> {
    drone: &'a str,
    /// How long ago the last upload or report came in.
    quiet_seconds: Option<i64>,
    files: Vec<Recording>,
}

/// The host name plus part of the machine id: every drone has the same address, and on some the same name.
pub fn drone_id() -> String {
    let read = |path| fs::read_to_string(path).unwrap_or_default().trim().to_string();
    let id = format!("{}-{:.6}", read("/proc/sys/kernel/hostname"), read("/etc/machine-id"));
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
}

pub fn list<'a>(working_dir: &Path, drone: &'a str, now: i64) -> List<'a> {
    let mut files: Vec<_> = describe(GPS_LOG.into(), &working_dir.join(GPS_LOG)).into_iter().collect();
    let mut latest = None;
    for folder in FOLDERS {
        for entry in fs::read_dir(working_dir.join("Output").join(folder)).into_iter().flatten().flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            if file.starts_with("com.drone.data.ResponseDataObject_") {
                continue;
            }
            if let Some(found) = describe(format!("{folder}/{file}"), &entry.path()) {
                latest = latest.max(Some(found.modified));
                files.push(found);
            }
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    List { drone, quiet_seconds: latest.map(|t| (now - t).max(0) / 1000), files }
}

fn describe(name: String, path: &Path) -> Option<Recording> {
    let about = fs::metadata(path).ok().filter(|m| m.is_file())?;
    let since_1970 = about.modified().unwrap_or(SystemTime::now()).duration_since(UNIX_EPOCH).unwrap_or_default();
    Some(Recording { name, size: about.len(), modified: since_1970.as_millis() as i64 })
}

/// Where a listed name is on disk. None for anything that `list` would not name.
pub fn path(working_dir: &Path, name: &str) -> Option<PathBuf> {
    if name == GPS_LOG {
        return Some(working_dir.join(name));
    }
    let mut parts = Path::new(name).components();
    match (parts.next()?, parts.next()?, parts.next()) {
        (Component::Normal(folder), Component::Normal(_), None) if FOLDERS.iter().any(|f| folder == *f) => {
            Some(working_dir.join("Output").join(name))
        }
        _ => None,
    }
}
