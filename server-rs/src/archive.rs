//! JSON copies of everything received, under `Output/` in the working directory.
use serde::Serialize;
use std::{
    fs::{self, OpenOptions},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
};

pub struct Archive {
    root: PathBuf,
}

impl Archive {
    pub fn new(working_dir: &Path) -> Self {
        Archive { root: working_dir.join("Output") }
    }

    /// `Output/messages/com.drone.data.<kind>_<ms>.json`, the Java server's names.
    pub fn message(&self, kind: &str, value: &impl Serialize) -> io::Result<PathBuf> {
        write_new(value, |suffix| {
            self.root.join("messages").join(format!("com.drone.data.{kind}_{}{suffix}.json", crate::now_ms()))
        })
    }

    /// `Output/<ms>/BaseAreaSensorDump.json`
    pub fn dump(&self, value: &impl Serialize) -> io::Result<PathBuf> {
        write_new(value, |suffix| {
            self.root.join(format!("{}{suffix}", crate::now_ms())).join("BaseAreaSensorDump.json")
        })
    }
}

/// Adds `_1`, `_2`... until the name is free.
fn write_new(value: &impl Serialize, path: impl Fn(&str) -> PathBuf) -> io::Result<PathBuf> {
    let json = serde_json::to_vec_pretty(value)?;
    let mut attempt = 0;
    loop {
        let path = path(&if attempt == 0 { String::new() } else { format!("_{attempt}") });
        fs::create_dir_all(path.parent().unwrap())?;
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => return file.write_all(&json).map(|()| path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => attempt += 1,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// Java named files by millisecond only and overwrote on a clash.
    #[test]
    fn files_written_in_the_same_millisecond_are_all_kept() {
        let dir = std::env::temp_dir().join(format!("drone-archive-{}", std::process::id()));
        let a = Archive::new(&dir);
        let paths: Vec<_> = (0..50).map(|i| a.message("ClientData", &json!({"i": i})).unwrap()).collect();
        for (i, p) in paths.iter().enumerate() {
            assert_eq!(serde_json::from_slice::<Value>(&std::fs::read(p).unwrap()).unwrap()["i"], i);
        }
        let d = (a.dump(&json!(1)).unwrap(), a.dump(&json!(2)).unwrap());
        assert_ne!(d.0, d.1);
        assert!(d.0.ends_with("BaseAreaSensorDump.json") && d.0.starts_with(dir.join("Output")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
