# Drone server (Rust)

A drop-in replacement for the Java server in `../server`: same port, paths, JSON, `server_config.json` and output files. It stores readings from the ground nodes and relays them to the other drones over the HaLow mesh and the LTE bridge.

| | Java | Rust |
| --- | --- | --- |
| File to deploy | 13 MB jar, plus Java 17 | one 1.3 MB file |
| Memory after the same test traffic (x86 PC) | 142 MB | 4 MB |
| Threads | 78 | 4 |

It has been tested on a PC and, for the ARM builds, in an emulator. It has not yet run on a Pi.

## Build and test

```bash
cargo test          # unit tests, plus tests over real sockets and a simulated serial port
(cd .. && python3 -m unittest discover laptop)
./build.sh          # tests, then writes ../deployment/drone-server-{armv7l,aarch64}
```

The binaries are static, so they do not depend on the Pi's OS version. `armv7l` needs a Pi 2 or newer.

## Run

```bash
cd ../deployment
sudo ./drone-server-$(uname -m) [config.json]
```

To switch a Pi over, change `ExecStart` in `drone-server.service` (kept in the four `*-deploy` repos):

```ini
ExecStart=/bin/sh -c 'exec ./drone-server-$(uname -m)'
```

`tail -f /dev/null |` is no longer needed: the server stops on SIGTERM or Ctrl-C, not when its input closes. To go back, restore the old line.

## Interface

| Request | What it does |
| --- | --- |
| `POST /` | Upload from a ground node. Stores it **and forwards it** to every drone |
| `POST /update` | Same, without forwarding |
| `POST /messenger` | Data or a GPS message from another drone. Stores, never forwards |
| `POST /messenger/send` | Sends a message to the drones it names |
| `GET /messenger` | `OK` |
| `GET /getBigDump`, or `GET /` with `Accept: application/json` | Everything stored |
| `GET /getIncrementalDump` | What is new since the last call |
| `GET /api/drone-gps` | Latest reading from the drone's GPS; 204 if there is none yet |
| `GET /recordings` | The drone's id, the files it has recorded, and how long ago the last upload came in |
| `GET /recordings/<drone id>/<name>` | One of those files |
| `GET /receive.py` | The laptop program below |

`server_config.json` has the same keys as before. `lteBridgeUrl` is new and optional (default `http://localhost:8099`). An empty `lteDroneTargets` still means **broadcast to every drone**, not "off".

Readings are kept in memory and are gone after a restart, as before. Every upload is also saved in `Output/messages/`.

## Copy the recordings to a laptop

`../laptop/receive.py` copies them by itself. The laptop needs Python 3.9 or newer, nothing else. The drone hands out the program too:

```bash
curl -O http://192.168.40.20/receive.py     # on the uas6 Wi-Fi, once
python3 receive.py                          # leave it running
```

It waits until no ground node has uploaded for 2 minutes, or 5 minutes at most, then copies everything new to `~/drone-recordings/<drone>/`. It remembers what it has, so nothing is copied twice, and a transfer that breaks off continues later. `--quiet-minutes`, `--wait-minutes`, `--folder` and `--once` change this.

- `messages/`: every upload, as saved in `Output/messages/`, from before a restart too. `readings.csv`: all readings in them as one table.
- `drone_gps_log.txt`: the drone's own position.
- `reports/`: test reports, on the drone image only.

The drone keeps its copy. Anyone on `uas6` or the mesh can fetch the recordings, as with `/getBigDump`.

The server has no time limit: it runs until it is stopped or the drone is switched off.

## Fixed compared with the Java server

- A decimal `elev` made the whole upload fail, which happens as soon as a node has a GPS fix.
- Per-reading GPS fields (`lat`, `lon`, `elev`, `fix`, `fixq`, `sats`, `hdop`) were thrown away. Any field a node sends is now kept.
- A node whose clock restarted (no RTC) was told it had nothing new to send.
- `rlog` was never recognised because of a curly quote in the code.
- One unreachable drone could use up all sender threads and stop relaying to the others. Each drone now has its own queue. A full queue is logged instead of dropping data silently.
- A URL in `otherDronesUrls` without `/messenger` made two drones forward to each other forever. The path is now added.
- Satellites in view covered only the last constellation. They are now added up.
- GPS sentences cut off before their checksum were accepted.
- A GPS that went silent kept reporting its last position. After 15 seconds it now reports `READ_ERROR` and reconnects.
- The incremental dump had wrong counts and failed if nothing had been received.
- A node's location stayed at -1/-1 if it had no fix at its first upload.
- Two messages in the same millisecond overwrote each other's file.
- Uploads that stall are cut off after 60 seconds, and connections from nodes that left are closed.

## Other differences

- An unreadable upload is no longer forwarded.
- A drone that keeps answering with a server error is given up on after 10 tries per message. An unreachable one is retried forever, as before.
- A dump is saved at most once per upload when the total passes a multiple of 10. Java wrote several copies of the same data.
- The log has one line per upload and per published GPS reading, not every payload and sentence.
- The empty template replies (`GET /` as text or XML, `GET /update`) are gone. `GET /` in a browser shows a small status page.

## Layout

`http.rs` routes, `protocol.rs` the node exchange, `store.rs` readings and dumps, `forward.rs` mesh and LTE, `gps.rs` serial port, `nmea.rs` GPS sentences, `archive.rs` and `recordings.rs` files, `model.rs` JSON types, `config.rs`.
