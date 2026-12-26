#!/usr/bin/env python3
"""Collects the recordings of every drone this laptop connects to. Needs only Python 3.9 or newer.

Leave it running and join the uas6 Wi-Fi. It copies a drone's recordings to ~/drone-recordings once no ground
node has uploaded for 2 minutes, or 5 minutes after it first saw them. Nothing is copied twice.
"""
import argparse, csv, datetime, http.client, json, os, pathlib, re, time, urllib.parse, urllib.request

GPS_LOG = "drone_gps_log.txt"           # grows all the time, so on its own it is no reason to send
NAME = re.compile(rf"{re.escape(GPS_LOG)}|(messages|reports)/[\w-][\w.-]*")
direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def write(path, content):
    """Never leaves half a file behind."""
    path.parent.mkdir(parents=True, exist_ok=True)
    part = path.with_name(path.name + ".part")
    part.write_bytes(content)
    os.replace(part, path)


def write_table(folder):
    """readings.csv: every reading of every ground node in this drone's messages, once."""
    rows, columns = {}, {}
    for path in sorted((folder / "messages").glob("*.json")):
        try:
            message = json.loads(path.read_bytes())
            node, readings = message["core"]["fox"], (message.get("data") or {}).get("dump") or []
        except (ValueError, KeyError, TypeError):
            continue                    # cut off by a power loss
        for r in readings:
            when = r.get("ts") or 0
            try:
                text = datetime.datetime.fromtimestamp(when, datetime.timezone.utc).strftime("%Y-%m-%d %H:%M:%S")
            except (OverflowError, ValueError, OSError):
                text = ""               # the node's clock was wrong
            rows[node, when, json.dumps(r, sort_keys=True)] = {"node": node, "time_utc": text, **r}
            columns.update(dict.fromkeys(r))
    with open(folder / "readings.csv", "w", newline="") as f:
        table = csv.DictWriter(f, ["node", "time_utc", *columns])
        table.writeheader()
        table.writerows(rows[key] for key in sorted(rows))
    return len(rows)


class Receiver:
    def __init__(self, url, folder, quiet, wait, clock=time.monotonic):
        self.url, self.folder, self.quiet, self.wait, self.clock = url, folder, quiet, wait, clock
        self.waiting_since = {}

    def get(self, path):
        with direct.open(self.url + urllib.parse.quote(path), timeout=15) as r:
            return r.read()

    def poll(self):
        """True if it copied everything new, False if there was nothing to do yet."""
        try:
            listed = json.loads(self.get("/recordings"))
        except (OSError, ValueError, http.client.HTTPException):
            return False                # not connected to a drone
        drone = re.sub(r"[^\w-]", "_", listed["drone"])
        folder = self.folder / drone
        record = folder / ".received.json"
        try:
            received = json.loads(record.read_text())
        except (OSError, ValueError):
            received = {}
        new = [f for f in listed["files"] if NAME.fullmatch(f["name"]) and received.get(f["name"]) != [f["size"], f["modified"]]]
        if all(f["name"] == GPS_LOG for f in new):
            self.waiting_since.pop(drone, None)
            return False
        if drone not in self.waiting_since:
            self.waiting_since[drone] = self.clock()
            print(f"{drone}: {len(new)} new files. Copying when uploads have been quiet for {self.quiet / 60:g} min, or in {self.wait / 60:g} min", flush=True)
        quiet = listed["quietSeconds"]
        if (quiet is None or quiet < self.quiet) and self.clock() - self.waiting_since[drone] < self.wait:
            return False
        try:
            for f in new:
                write(folder / f["name"], self.get(f"/recordings/{listed['drone']}/{f['name']}"))
                received[f["name"]] = [f["size"], f["modified"]]
        except (OSError, http.client.HTTPException) as e:
            print(f"{drone}: interrupted ({e}). Continuing when it is back", flush=True)
            return False
        finally:
            write(record, json.dumps(received).encode())
        del self.waiting_since[drone]
        print(f"{drone}: done, {len(new)} files copied. {write_table(folder)} readings in {folder / 'readings.csv'}", flush=True)
        return True


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--drone", default="192.168.40.20", help="address of the drone (default: the same for all, on uas6)")
    p.add_argument("--folder", type=pathlib.Path, default=pathlib.Path.home() / "drone-recordings")
    p.add_argument("--quiet-minutes", type=float, default=2, help="copy once nothing was uploaded for this long")
    p.add_argument("--wait-minutes", type=float, default=5, help="copy after this long even if uploads continue")
    p.add_argument("--once", action="store_true", help="stop after the first copy")
    args = p.parse_args()
    receiver = Receiver(f"http://{args.drone}", args.folder, args.quiet_minutes * 60, args.wait_minutes * 60)
    print(f"Waiting for a drone at {args.drone}. Ctrl-C stops", flush=True)
    try:
        while not (receiver.poll() and args.once):
            time.sleep(5)
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
