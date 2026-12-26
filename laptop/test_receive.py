"""python3 -m unittest discover laptop"""
import contextlib, csv, http.server, io, json, pathlib, tempfile, threading, unittest, urllib.parse

import receive


class Drone(http.server.BaseHTTPRequestHandler):
    """Answers like the drone server; `files` maps a name to (content, modified)."""
    files, quiet, id, fetched, broken = {}, 0, "drone-1-ab", [], None

    def do_GET(self):
        path = urllib.parse.unquote(self.path)
        if path == "/recordings":
            files = [{"name": n, "size": len(c), "modified": m} for n, (c, m) in self.files.items()]
            return self.reply(200, json.dumps({"drone": self.id, "quietSeconds": self.quiet, "files": files}).encode())
        name = path.removeprefix(f"/recordings/{self.id}/")
        if name not in self.files or name == self.broken:
            return self.reply(404, b"")
        self.fetched.append(name)
        self.reply(200, self.files[name][0])

    def reply(self, code, body):
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def upload(fox, *readings):
    return json.dumps({"core": {"fox": fox}, "data": {"fox": fox, "dump": list(readings)}}).encode()


class Receive(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = pathlib.Path(folder.name)
        self.drone = type("ThisDrone", (Drone,), {"files": {}, "fetched": []})
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), self.drone)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.now = 0
        self.receiver = self.start(server.server_port)
        self.port = server.server_port

    def start(self, port):
        return receive.Receiver(f"http://127.0.0.1:{port}", self.folder, quiet=120, wait=300, clock=lambda: self.now)

    def poll(self, now, quiet):
        self.now, self.drone.quiet = now, quiet
        with contextlib.redirect_stdout(io.StringIO()):
            return self.receiver.poll()

    def test_waits_until_recording_is_quiet(self):
        self.drone.files["messages/a.json"] = (upload(4), 1)
        self.assertFalse(self.poll(0, quiet=5))
        self.assertTrue(self.poll(20, quiet=125))
        self.assertEqual((self.folder / "drone-1-ab/messages/a.json").read_bytes(), upload(4))

    def test_does_not_wait_forever_for_quiet(self):
        self.drone.files["messages/a.json"] = (upload(4), 1)
        self.assertFalse(self.poll(0, quiet=5))
        self.assertFalse(self.poll(299, quiet=5))
        self.assertTrue(self.poll(301, quiet=5))

    def test_nothing_is_sent_twice_even_after_a_restart_or_after_moving_the_files(self):
        self.drone.files["messages/a.json"] = (upload(4), 1)
        self.assertTrue(self.poll(0, quiet=200))
        (self.folder / "drone-1-ab/messages/a.json").unlink()
        self.receiver = self.start(self.port)
        self.assertFalse(self.poll(1000, quiet=1200))
        self.drone.files["messages/b.json"] = (upload(4), 2)
        self.assertTrue(self.poll(2000, quiet=200))
        self.assertEqual(self.drone.fetched, ["messages/a.json", "messages/b.json"])

    def test_the_gps_log_only_goes_along_with_new_data(self):
        self.drone.files.update({"messages/a.json": (upload(4), 1), "drone_gps_log.txt": (b"1", 1)})
        self.assertTrue(self.poll(0, quiet=200))
        self.drone.files["drone_gps_log.txt"] = (b"12", 2)
        self.assertFalse(self.poll(1000, quiet=1200))
        self.drone.files["messages/b.json"] = (upload(4), 3)
        self.assertTrue(self.poll(1010, quiet=200))
        self.assertEqual((self.folder / "drone-1-ab/drone_gps_log.txt").read_bytes(), b"12")

    def test_an_interrupted_transfer_continues_where_it_stopped(self):
        self.drone.files.update({"messages/a.json": (upload(4), 1), "messages/b.json": (upload(4), 2)})
        self.drone.broken = "messages/b.json"
        self.assertFalse(self.poll(0, quiet=200))
        self.drone.broken = None
        self.receiver = self.start(self.port)
        self.assertTrue(self.poll(10, quiet=200))
        self.assertEqual(self.drone.fetched, ["messages/a.json", "messages/b.json"])

    def test_two_drones_at_the_same_address_are_kept_apart(self):
        self.drone.files["drone_gps_log.txt"] = (b"one", 1)
        self.drone.files["messages/a.json"] = (upload(4), 1)
        self.assertTrue(self.poll(0, quiet=200))
        self.drone.id, self.drone.files["drone_gps_log.txt"] = "drone-2-cd", (b"two", 1)
        self.assertTrue(self.poll(10, quiet=200))
        self.assertEqual([(self.folder / d / "drone_gps_log.txt").read_text() for d in ("drone-1-ab", "drone-2-cd")], ["one", "two"])

    def test_a_drone_cannot_write_outside_its_folder(self):
        self.drone.files["../../evil"] = (b"x", 1)
        self.assertFalse(self.poll(0, quiet=200))
        self.assertEqual(self.drone.fetched, [])

    def test_a_node_with_a_broken_clock_does_not_stop_the_table(self):
        self.drone.files["messages/a.json"] = (upload(4, {"ts": 10**18}, {"ts": None}, {"ts": 5}), 1)
        self.assertTrue(self.poll(0, quiet=200))
        self.assertEqual(len((self.folder / "drone-1-ab/readings.csv").read_text().splitlines()), 4)

    def test_readings_table_has_each_reading_once(self):
        first, second = {"ts": 1000, "t": 20.5}, {"ts": 1030, "t": 21, "lat": 38.9}
        self.drone.files.update({"messages/a.json": (upload(4, first), 1), "messages/b.json": (upload(4, first, second), 2),
                                 "messages/c.json": (b"", 3), "messages/d.json": (b'{"core": {"fox": 4}}', 4)})
        self.assertTrue(self.poll(0, quiet=200))
        with open(self.folder / "drone-1-ab/readings.csv", newline="") as f:
            rows = list(csv.DictReader(f))
        self.assertEqual([(r["node"], r["ts"], r["t"], r["lat"]) for r in rows], [("4", "1000", "20.5", ""), ("4", "1030", "21", "38.9")])
        self.assertEqual(rows[0]["time_utc"], "1970-01-01 00:16:40")


if __name__ == "__main__":
    unittest.main()
