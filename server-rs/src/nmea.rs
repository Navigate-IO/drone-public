//! NMEA 0183 from the drone's own GPS receiver.
use serde::Serialize;
use std::collections::BTreeMap;

pub const CSV_HEADER: &str = "localTimestamp,utcTimestamp,utcDate,utcTime,latitude,longitude,altitude,speed,trackAngle,magneticVariation,fixQuality,fixType,satelliteCount,satellitesInViewCount,satellitesInViewPrns,hdop,vdop,pdop,geoidHeight";

/// Forget a constellation that has not been reported for this long.
const SATELLITE_VIEW_TTL_MS: i64 = 10_000;

/// What the receiver last told us. Unknown values are left out of the JSON.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpsReading {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
    /// Metres above mean sea level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub altitude: Option<f64>,
    /// Knots, as in the RMC sentence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_angle: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub magnetic_variation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_quality: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_type: Option<i32>,
    /// Satellites used for the position.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub satellite_count: Option<i32>,
    /// Satellites visible, over all constellations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub satellites_in_view_count: Option<i32>,
    pub satellites_in_view_prns: Vec<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdop: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vdop: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdop: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geoid_height: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utc_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utc_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utc_timestamp: Option<String>,
    pub local_timestamp: i64,
}

impl GpsReading {
    /// Stands in when there is no receiver; `status` says why.
    pub fn placeholder(status: &str, now: i64) -> Self {
        let (f, i, s) = (Some(-1.0), Some(-1), Some(status.to_string()));
        GpsReading {
            latitude: f, longitude: f, altitude: f, speed: f, track_angle: f, magnetic_variation: f,
            fix_quality: i, fix_type: i, satellite_count: i, satellites_in_view_count: i,
            satellites_in_view_prns: vec![],
            hdop: f, vdop: f, pdop: f, geoid_height: f,
            utc_date: s.clone(), utc_time: s.clone(), utc_timestamp: s,
            local_timestamp: now,
        }
    }

    pub fn csv(&self) -> String {
        let f = |v: Option<f64>| v.map_or(String::new(), |v| format!("{v:?}"));
        let i = |v: Option<i32>| v.map_or(String::new(), |v| v.to_string());
        let s = |v: &Option<String>| v.clone().unwrap_or_default();
        let prns: Vec<_> = self.satellites_in_view_prns.iter().map(i32::to_string).collect();
        [
            self.local_timestamp.to_string(), s(&self.utc_timestamp), s(&self.utc_date), s(&self.utc_time),
            f(self.latitude), f(self.longitude), f(self.altitude), f(self.speed), f(self.track_angle),
            f(self.magnetic_variation), i(self.fix_quality), i(self.fix_type), i(self.satellite_count),
            i(self.satellites_in_view_count), prns.join("|"), f(self.hdop), f(self.vdop), f(self.pdop),
            f(self.geoid_height),
        ]
        .join(",")
    }
}

struct View {
    seen_at: i64,
    count: i32,
    prns: Vec<i32>,
}

#[derive(Default)]
pub struct Parser {
    now: GpsReading,
    /// Year, month and day from the last RMC; GGA only carries the time.
    date: Option<(u32, u32, u32)>,
    /// By talker: GP, GL, GA...
    views: BTreeMap<String, View>,
}

impl Parser {
    /// Returns one reading per usable sentence in the line.
    pub fn feed(&mut self, line: &str, now_ms: i64) -> Vec<GpsReading> {
        let mut readings = vec![];
        for sentence in line.split('$').skip(1) {
            let Some(body) = verified_body(sentence) else { continue };
            let fields: Vec<&str> = body.split(',').map(str::trim).collect();
            let kind = fields[0];
            if kind.len() < 5 {
                continue;
            }
            let (talker, kind) = kind.split_at(kind.len() - 3);
            let used = match kind {
                "RMC" => self.rmc(&fields),
                "GGA" => self.gga(&fields),
                "GSA" => self.gsa(&fields),
                "GSV" => self.gsv(talker, &fields, now_ms),
                _ => false,
            };
            if used {
                self.now.local_timestamp = now_ms;
                readings.push(self.now.clone());
            }
        }
        readings
    }

    fn rmc(&mut self, f: &[&str]) -> bool {
        if f.len() < 10 {
            return false;
        }
        self.date = parse_date(f[9]).or(self.date);
        self.now.utc_date = text(f[9]);
        self.set_time(f[1]);
        let has_fix = f[2].eq_ignore_ascii_case("A");
        let field = |i: usize| f.get(i).copied().unwrap_or("");
        let mut variation = number(field(10));
        if field(11).eq_ignore_ascii_case("W") {
            variation = variation.map(|v| -v.abs());
        }
        let r = &mut self.now;
        update(&mut r.latitude, coordinate(f[3], f[4]), f[3], has_fix);
        update(&mut r.longitude, coordinate(f[5], f[6]), f[5], has_fix);
        update(&mut r.speed, number(f[7]), f[7], has_fix);
        update(&mut r.track_angle, number(f[8]), f[8], has_fix);
        update(&mut r.magnetic_variation, variation, field(10), has_fix);
        if !has_fix {
            r.fix_quality = Some(0);
        } else if r.fix_quality.unwrap_or(0) <= 0 {
            r.fix_quality = Some(1);
        }
        true
    }

    fn gga(&mut self, f: &[&str]) -> bool {
        if f.len() < 10 {
            return false;
        }
        self.set_time(f[1]);
        let quality = integer(f[6]);
        let has_fix = quality != Some(0);
        let geoid = f.get(11).copied().unwrap_or("");
        let r = &mut self.now;
        update(&mut r.latitude, coordinate(f[2], f[3]), f[2], has_fix);
        update(&mut r.longitude, coordinate(f[4], f[5]), f[4], has_fix);
        update(&mut r.hdop, number(f[8]), f[8], has_fix);
        update(&mut r.altitude, number(f[9]), f[9], has_fix);
        update(&mut r.geoid_height, number(geoid), geoid, has_fix);
        r.fix_quality = quality.or(r.fix_quality);
        r.satellite_count = integer(f[7]).or(r.satellite_count);
        true
    }

    fn gsa(&mut self, f: &[&str]) -> bool {
        // Type, mode, fix type, 12 satellite slots, PDOP, HDOP, VDOP.
        if f.len() < 18 {
            return false;
        }
        let r = &mut self.now;
        r.fix_type = integer(f[2]).or(r.fix_type);
        r.pdop = number(f[15]).or(r.pdop);
        r.hdop = number(f[16]).or(r.hdop);
        r.vdop = number(f[17]).or(r.vdop);
        true
    }

    /// Each constellation sends its own group of GSV sentences.
    fn gsv(&mut self, talker: &str, f: &[&str], now_ms: i64) -> bool {
        if f.len() < 4 {
            return false;
        }
        let view = self.views.entry(talker.into()).or_insert(View { seen_at: 0, count: 0, prns: vec![] });
        view.seen_at = now_ms;
        view.count = integer(f[3]).unwrap_or(view.count);
        if integer(f[2]) == Some(1) {
            view.prns.clear();
        }
        // Four fields per satellite; NMEA 4.1 appends a lone signal id.
        for [prn, ..] in f[4..].as_chunks::<4>().0 {
            if let Some(prn) = integer(prn).filter(|&p| p > 0) {
                if !view.prns.contains(&prn) {
                    view.prns.push(prn);
                }
            }
        }
        self.views.retain(|_, v| now_ms - v.seen_at <= SATELLITE_VIEW_TTL_MS);
        self.now.satellites_in_view_count = Some(self.views.values().map(|v| v.count).sum());
        self.now.satellites_in_view_prns = self.views.values().flat_map(|v| v.prns.clone()).collect();
        true
    }

    fn set_time(&mut self, raw: &str) {
        self.now.utc_time = text(raw);
        let date = self.date.unwrap_or_else(|| civil_date(crate::now_ms().div_euclid(86_400_000)));
        if let Some(timestamp) = iso_timestamp(date, raw) {
            self.now.utc_timestamp = Some(timestamp);
        }
    }
}

/// With a fix, keep the old value when the new one is missing. Without a fix,
/// an empty field means the receiver no longer knows.
fn update(slot: &mut Option<f64>, new: Option<f64>, raw: &str, has_fix: bool) {
    if new.is_some() {
        *slot = new;
    } else if !has_fix && raw.is_empty() {
        *slot = None;
    }
}

/// The text between `$` and `*`, if the checksum after it is right.
fn verified_body(sentence: &str) -> Option<&str> {
    let (body, rest) = sentence.split_once('*')?;
    let expected = u8::from_str_radix(rest.get(..2)?, 16).ok()?;
    (body.bytes().fold(0, |a, b| a ^ b) == expected).then_some(body)
}

fn text(raw: &str) -> Option<String> {
    (!raw.is_empty()).then(|| raw.to_string())
}

fn number(raw: &str) -> Option<f64> {
    raw.parse().ok().filter(|v: &f64| v.is_finite())
}

fn integer(raw: &str) -> Option<i32> {
    raw.parse().ok()
}

/// `ddmm.mmmm` or `dddmm.mmmm` to signed degrees.
fn coordinate(raw: &str, hemisphere: &str) -> Option<f64> {
    let value = number(raw)?;
    let degrees = (value / 100.0).trunc();
    let result = degrees + (value - degrees * 100.0) / 60.0;
    match hemisphere {
        "N" | "E" => Some(result),
        "S" | "W" => Some(-result),
        _ => None,
    }
}

fn two_digits(raw: &str, at: usize) -> Option<u32> {
    raw.get(at..at + 2)?.parse().ok()
}

fn parse_date(raw: &str) -> Option<(u32, u32, u32)> {
    let (day, month, year) = (two_digits(raw, 0)?, two_digits(raw, 2)?, two_digits(raw, 4)?);
    let year = if year >= 80 { 1900 + year } else { 2000 + year };
    ((1..=12).contains(&month) && (1..=31).contains(&day)).then_some((year, month, day))
}

fn iso_timestamp((year, month, day): (u32, u32, u32), raw: &str) -> Option<String> {
    let (h, m, s) = (two_digits(raw, 0)?, two_digits(raw, 2)?, two_digits(raw, 4)?);
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    let fraction = raw.get(7..).unwrap_or("").trim_end_matches('0');
    let fraction = if fraction.is_empty() { String::new() } else { format!(".{fraction:0<3}") };
    Some(format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}{fraction}Z"))
}

/// Days since 1970 to a calendar date.
fn civil_date(days: i64) -> (u32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year as u32, month as u32, (doy - (153 * mp + 2) / 5 + 1) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RMC: &str = "GNRMC,053301.000,A,3856.6996,N,07724.2872,W,0.51,26.04,100126,,,A";
    const GGA: &str = "GNGGA,053302.000,3856.6996,N,07724.2873,W,1,08,1.30,89.6,M,-33.4,M,,";

    /// Adds `$` and the checksum.
    fn frame(body: &str) -> String {
        format!("${body}*{:02X}", body.bytes().fold(0, |a, b| a ^ b))
    }
    fn last(p: &mut Parser, body: &str) -> GpsReading {
        p.feed(&frame(body), 1).pop().expect("sentence should be accepted")
    }
    fn close(a: Option<f64>, b: f64) { assert!((a.unwrap() - b).abs() < 1e-6, "{a:?} vs {b}") }

    /// The capture used by the Java test, several sentences on one line.
    #[test]
    fn reads_a_captured_line_of_mixed_sentences() {
        let line = "$GLGSA,A,3,65,66,81,72,88,,,,,,,,1.55,1.30,0.84*1E $GNRMC,053301.000,A,3856.6996,N,07724.2872,W,0.51,26.04,100126,,,A*57 $GNVTG,26.04,T,,M,0.51,N,0.95,K,A*1B $GNGGA,053302.000,3856.6996,N,07724.2873,W,1,08,1.30,89.6,M,-33.4,M,,*73";
        let readings = Parser::default().feed(line, 5);
        assert_eq!(readings.len(), 3); // VTG is not used
        let r = &readings[2];
        close(r.latitude, 38.944993);
        close(r.longitude, -77.404788);
        assert_eq!((r.altitude, r.geoid_height, r.speed, r.track_angle), (Some(89.6), Some(-33.4), Some(0.51), Some(26.04)));
        assert_eq!((r.pdop, r.hdop, r.vdop), (Some(1.55), Some(1.30), Some(0.84)));
        assert_eq!((r.fix_quality, r.fix_type, r.satellite_count), (Some(1), Some(3), Some(8)));
        assert_eq!((r.utc_date.as_deref(), r.utc_time.as_deref()), (Some("100126"), Some("053302.000")));
        assert_eq!(r.utc_timestamp.as_deref(), Some("2026-01-10T05:33:02Z"));
        assert_eq!(r.local_timestamp, 5);
    }

    #[test]
    fn damaged_sentences_are_ignored() {
        let mut p = Parser::default();
        let good = frame(RMC);
        assert!(p.feed(&good.replace("3856", "3857"), 1).is_empty(), "wrong checksum");
        assert!(p.feed(&good[..40], 1).is_empty(), "cut off before the checksum");
        assert!(p.feed("$GNRMC*", 1).is_empty());
        assert!(p.feed("\u{0}\u{fffd}$$,,*zz", 1).is_empty());
        assert_eq!(p.feed(&format!("6,N,*11\u{0}{good}\r"), 1).len(), 1, "noise before a good one");
    }

    #[test]
    fn south_and_west_are_negative() {
        let r = last(&mut Parser::default(), "GPRMC,010203.25,A,3330.0000,S,07015.0000,W,1.0,2.0,311299,3.5,W,A");
        assert_eq!((r.latitude, r.longitude, r.magnetic_variation), (Some(-33.5), Some(-70.25), Some(-3.5)));
        assert_eq!(r.utc_timestamp.as_deref(), Some("1999-12-31T01:02:03.250Z"));
    }

    #[test]
    fn losing_the_fix_clears_the_position() {
        let mut p = Parser::default();
        last(&mut p, RMC);
        let r = last(&mut p, "GNRMC,053303.000,V,,,,,,,100126,,,N");
        assert_eq!((r.latitude, r.longitude, r.speed, r.fix_quality), (None, None, None, Some(0)));
    }

    #[test]
    fn gga_without_a_fix_clears_position_and_altitude() {
        let mut p = Parser::default();
        last(&mut p, GGA);
        let r = last(&mut p, "GNGGA,053303.000,,,,,0,00,,,M,,M,,");
        assert_eq!((r.latitude, r.longitude, r.altitude, r.fix_quality, r.satellite_count), (None, None, None, Some(0), Some(0)));
    }

    /// Java kept only the last constellation: 10 satellites used, 2 in view.
    #[test]
    fn satellites_in_view_add_up_over_constellations() {
        let mut p = Parser::default();
        last(&mut p, "GPGSV,2,1,05,01,40,083,46,02,17,308,41,12,07,344,39,14,22,228,45");
        last(&mut p, "GPGSV,2,2,05,20,10,100,30");
        let r = last(&mut p, "GLGSV,1,1,02,65,40,083,46,74,17,308,41");
        assert_eq!(r.satellites_in_view_count, Some(7));
        assert_eq!(r.satellites_in_view_prns, [65, 74, 1, 2, 12, 14, 20]);
        let r = last(&mut p, "GPGSV,1,1,01,30,40,083,46");
        assert_eq!((r.satellites_in_view_count, r.satellites_in_view_prns), (Some(3), vec![65, 74, 30]));
    }

    #[test]
    fn a_constellation_that_stops_reporting_is_dropped() {
        let mut p = Parser::default();
        p.feed(&frame("GLGSV,1,1,02,65,40,083,46,74,17,308,41"), 0);
        let r = p.feed(&frame("GPGSV,1,1,01,30,40,083,46"), 60_000).pop().unwrap();
        assert_eq!(r.satellites_in_view_count, Some(1));
    }

    /// NMEA 4.1 adds a signal id after the satellites.
    #[test]
    fn a_trailing_signal_id_is_not_a_satellite() {
        let r = last(&mut Parser::default(), "GPGSV,1,1,01,30,40,083,46,8");
        assert_eq!(r.satellites_in_view_prns, [30]);
    }

    #[test]
    fn csv_matches_the_java_log() {
        let mut p = Parser::default();
        last(&mut p, RMC);
        last(&mut p, "GLGSV,1,1,02,65,40,083,46,74,17,308,41");
        let mut r = last(&mut p, GGA);
        r.latitude = Some(39.0);
        assert_eq!(r.csv(), "1,2026-01-10T05:33:02Z,100126,053302.000,39.0,-77.40478833333333,89.6,0.51,26.04,,1,,8,2,65|74,1.3,,,-33.4");
    }

    #[test]
    fn json_uses_java_names_and_leaves_out_unknowns() {
        let v = serde_json::to_value(last(&mut Parser::default(), "GPRMC,010203.000,V,,,,,,,,,,N")).unwrap();
        assert_eq!(v["fixQuality"], 0);
        assert_eq!(v["satellitesInViewPrns"], serde_json::json!([]));
        assert!(v.get("latitude").is_none());
    }

    #[test]
    fn calendar_dates() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(19_782), (2024, 2, 29));
        assert_eq!(civil_date(20_811), (2026, 12, 24));
    }

    #[test]
    fn placeholder_is_all_minus_one() {
        let v = serde_json::to_value(GpsReading::placeholder("NO_SENSOR", 9)).unwrap();
        assert_eq!((&v["latitude"], &v["fixQuality"], &v["utcTime"]), (&(-1.0).into(), &(-1).into(), &"NO_SENSOR".into()));
    }
}
