//! All readings received this flight, in memory.
use crate::model::{ClientData, Core, Reading};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Serialize, Clone, Copy)]
struct Location {
    fox: i64,
    lat: f64,
    lng: f64,
    elev: f64,
}

impl Location {
    /// The firmware sends -1/-1 when it has no position.
    fn is_known(&self) -> bool {
        (self.lat, self.lng) != (-1.0, -1.0) && (self.lat, self.lng) != (0.0, 0.0)
    }
}

struct Node {
    location: Location,
    /// In arrival order.
    readings: Vec<Reading>,
    /// Timestamp to positions in `readings`.
    by_time: BTreeMap<i64, Vec<usize>>,
    /// How many readings the incremental dump has already handed out.
    exported: usize,
}

#[derive(Clone, Copy)]
struct Counters {
    sorties: u32,
    first: i64,
    last: i64,
}

impl Counters {
    const NEW: Counters = Counters { sorties: 0, first: -1, last: 0 };

    fn tick(&mut self, now: i64) {
        self.sorties += 1;
        self.last = now;
        if self.first <= 0 {
            self.first = now;
        }
    }
}

pub struct Store {
    team: String,
    take_off: i64,
    nodes: Vec<Node>,
    full: Counters,
    increment: Counters,
}

impl Store {
    pub fn new(team: &str, take_off: i64) -> Self {
        Store { team: team.into(), take_off, nodes: vec![], full: Counters::NEW, increment: Counters::NEW }
    }

    pub fn total(&self) -> usize {
        self.nodes.iter().map(|n| n.readings.len()).sum()
    }

    /// Stores the readings we do not have yet and returns how many there were.
    pub fn add(&mut self, client: &ClientData) -> usize {
        let Core { fox, lat, lon, elev, .. } = client.core;
        let location = Location { fox, lat, lng: lon, elev };
        let node = match self.nodes.iter().position(|n| n.location.fox == fox) {
            Some(i) => &mut self.nodes[i],
            None => {
                self.nodes.push(Node { location, readings: vec![], by_time: BTreeMap::new(), exported: 0 });
                self.nodes.last_mut().unwrap()
            }
        };
        if location.is_known() {
            node.location = location;
        }
        let before = node.readings.len();
        for reading in client.data.iter().flat_map(|d| &d.dump) {
            // Compare whole readings: after a node loses its clock, a new
            // sample can carry a timestamp we have already seen.
            let same_time = node.by_time.entry(reading.ts).or_default();
            if !same_time.iter().any(|&i| node.readings[i] == *reading) {
                same_time.push(node.readings.len());
                node.readings.push(reading.clone());
            }
        }
        node.readings.len() - before
    }

    /// Where a node holding readings from `oldest` to `newest` should start
    /// sending. Stored readings later than `newest` come from before the node's
    /// clock was reset, so they say nothing about what it still has to send.
    pub fn resume_from(&self, fox: i64, oldest: i64, newest: i64) -> i64 {
        self.nodes
            .iter()
            .find(|n| n.location.fox == fox)
            .and_then(|n| n.by_time.range(..=newest).next_back())
            .map_or(oldest, |(latest, _)| oldest.max(latest + 1))
    }

    pub fn dump(&mut self, now: i64) -> Value {
        self.full.tick(now);
        self.snapshot()
    }

    /// The full dump without counting it as a sortie.
    pub fn snapshot(&self) -> Value {
        self.render(self.full, |_| 0)
    }

    /// Readings that arrived since the previous call.
    pub fn take_increment(&mut self, now: i64) -> Value {
        self.increment.tick(now);
        let result = self.render(self.increment, |n| n.exported);
        for node in &mut self.nodes {
            node.exported = node.readings.len();
        }
        result
    }

    fn render(&self, counters: Counters, start: impl Fn(&Node) -> usize) -> Value {
        let nodes: Vec<_> = self.nodes.iter().filter(|n| start(n) == 0 || start(n) < n.readings.len()).collect();
        json!({
            "team": self.team,
            "foundCount": self.nodes.len(),
            "sortieCount": counters.sorties,
            "earliestTakeOff": self.take_off,
            "lastLanding": counters.last,
            "firstDumpTime": counters.first,
            "lastDumpTime": counters.last,
            "totalSampleCount": self.total(),
            "collectData": nodes.iter()
                .map(|n| json!({"foxNodeId": n.location.fox, "data": n.readings[start(n)..]}))
                .collect::<Vec<_>>(),
            "sensorLocations": nodes.iter().map(|n| json!({"sensorLoc": n.location})).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn upload(fox: i64, readings: &[(i64, f64)]) -> ClientData {
        let dump: Vec<_> = readings.iter().map(|(ts, t)| json!({"rts": ts, "t": t})).collect();
        serde_json::from_value(json!({
            "core": {"ccmd": "rval", "fox": fox, "lat": 64.8, "lon": -147.7, "elev": 121.3},
            "data": {"fox": fox, "dlen": dump.len(), "dump": dump}
        })).unwrap()
    }
    fn store() -> Store { Store::new("T", 7) }
    fn timestamps(dump: &Value, node: usize) -> Vec<i64> {
        dump["collectData"][node]["data"].as_array().unwrap().iter().map(|r| r["ts"].as_i64().unwrap()).collect()
    }

    #[test]
    fn unknown_node_sends_from_its_oldest_reading() {
        assert_eq!(store().resume_from(4, 1000, 1060), 1000);
    }

    #[test]
    fn known_node_resumes_after_the_last_stored_reading() {
        let mut s = store();
        s.add(&upload(4, &[(1000, 1.0), (1060, 1.0)]));
        assert_eq!(s.resume_from(4, 1000, 1120), 1061);
        assert_eq!(s.resume_from(4, 1000, 1060), 1061);
    }

    #[test]
    fn node_whose_buffer_moved_past_our_data_sends_from_its_oldest() {
        let mut s = store();
        s.add(&upload(4, &[(1000, 1.0)]));
        assert_eq!(s.resume_from(4, 2000, 2060), 2000);
    }

    /// Without an RTC the node clock restarts near 1970 on every boot.
    #[test]
    fn node_whose_clock_went_back_still_uploads() {
        let mut s = store();
        s.add(&upload(4, &[(1000, 1.0)]));
        assert_eq!(s.resume_from(4, 5, 35), 5);
        s.add(&upload(4, &[(5, 1.0), (35, 1.0)]));
        assert_eq!(s.resume_from(4, 5, 65), 36);
    }

    #[test]
    fn repeated_readings_are_stored_once() {
        let mut s = store();
        assert_eq!(s.add(&upload(4, &[(1000, 1.0), (1000, 1.0), (1030, 1.0)])), 2);
        assert_eq!(s.add(&upload(4, &[(1030, 1.0), (1060, 1.0)])), 1);
        assert_eq!(timestamps(&s.dump(1), 0), [1000, 1030, 1060]);
    }

    #[test]
    fn different_readings_with_the_same_timestamp_are_both_kept() {
        let mut s = store();
        s.add(&upload(4, &[(30, 21.0)]));
        assert_eq!(s.add(&upload(4, &[(30, 25.0)])), 1);
    }

    #[test]
    fn dump_has_the_java_layout() {
        let mut s = store();
        s.add(&upload(4, &[(1000, 1.5)]));
        assert_eq!(s.dump(99), json!({
            "team": "T", "foundCount": 1, "sortieCount": 1, "earliestTakeOff": 7,
            "lastLanding": 99, "firstDumpTime": 99, "lastDumpTime": 99, "totalSampleCount": 1,
            "collectData": [{"foxNodeId": 4, "data": [{"ts": 1000, "t": 1.5}]}],
            "sensorLocations": [{"sensorLoc": {"fox": 4, "lat": 64.8, "lng": -147.7, "elev": 121.3}}]
        }));
    }

    #[test]
    fn first_dump_time_stays_while_sorties_count_up() {
        let mut s = store();
        s.dump(50);
        let d = s.dump(60);
        assert_eq!((&d["firstDumpTime"], &d["lastDumpTime"], &d["sortieCount"]), (&json!(50), &json!(60), &json!(2)));
    }

    #[test]
    fn increment_returns_only_what_is_new() {
        let mut s = store();
        s.add(&upload(4, &[(1000, 1.0)]));
        s.add(&upload(7, &[(1000, 1.0)]));
        assert_eq!(s.take_increment(1)["collectData"].as_array().unwrap().len(), 2);
        assert_eq!(s.take_increment(2)["collectData"], json!([]));
        s.add(&upload(7, &[(1030, 1.0)]));
        let d = s.take_increment(3);
        assert_eq!(d["collectData"], json!([{"foxNodeId": 7, "data": [{"ts": 1030, "t": 1.0}]}]));
        assert_eq!(d["sensorLocations"].as_array().unwrap().len(), 1);
        assert_eq!(d["sortieCount"], 3);
    }

    /// Java reported 5 samples here while returning 10, and counted node 4 twice.
    #[test]
    fn increment_counts_match_the_full_dump() {
        let mut s = store();
        s.add(&upload(4, &[(1000, 1.0)]));
        s.add(&upload(4, &[(1030, 1.0)]));
        s.take_increment(1);
        s.add(&upload(4, &[(1060, 1.0)]));
        let d = s.take_increment(2);
        assert_eq!((&d["foundCount"], &d["totalSampleCount"]), (&json!(1), &json!(3)));
    }

    #[test]
    fn increment_before_any_data_is_empty() {
        assert_eq!(store().take_increment(1)["collectData"], json!([]));
    }

    #[test]
    fn location_is_filled_in_once_the_node_gets_a_gps_fix() {
        let mut s = store();
        let mut first = upload(4, &[(1000, 1.0)]);
        (first.core.lat, first.core.lon, first.core.elev) = (-1.0, -1.0, -1.0);
        s.add(&first);
        s.add(&upload(4, &[(1030, 1.0)]));
        s.add(&first);
        assert_eq!(s.dump(1)["sensorLocations"][0]["sensorLoc"]["lat"], 64.8);
    }
}
