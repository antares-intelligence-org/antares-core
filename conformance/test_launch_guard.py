"""Tests of conformance/launch_guard.py. Run: python3 -I -m unittest conformance/test_launch_guard.py
(or python3 -I conformance/test_launch_guard.py).

A fake broker (a small Python script) stands in for the binary: it writes a marker file the
moment it is executed and serves /health on ANTARES_BIND. Refusals are checked by the marker
never appearing. No test binds a non-loopback or wildcard address: the listener check is tested
on recorded /proc and lsof output.
"""

import importlib.util
import json
import os
import socket
import stat
import sys
import tempfile
import textwrap
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("launch_guard", os.path.join(HERE, "launch_guard.py"))
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)

FAKE = textwrap.dedent(
    """\
    #!{python} -I
    import json, os, sys
    from http.server import BaseHTTPRequestHandler, HTTPServer
    open(os.environ["FAKE_MARKER"] if "FAKE_MARKER" in os.environ else "{marker}", "a").write(repr(sys.argv) + "\\n")
    host, _, port = os.environ["ANTARES_BIND"].rpartition(":")
    class H(BaseHTTPRequestHandler):
        def do_GET(self):
            body = json.dumps({{"status": "UP", "commit": "fake123", "argv": sys.argv[1:],
                               "data": os.environ.get("ANTARES_DATA_FILE")}}).encode()
            self.send_response(200); self.send_header("Content-Length", str(len(body))); self.end_headers()
            self.wfile.write(body)
        def log_message(self, *a): pass
    HTTPServer((host, int(port)), H).serve_forever()
    """
)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Guard(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="guard-test-")
        self.marker = os.path.join(self.dir, "executed")
        self.binary = os.path.join(self.dir, "fake-antares-core")
        with open(self.binary, "w") as f:
            f.write(FAKE.format(python=sys.executable, marker=self.marker))
        os.chmod(self.binary, os.stat(self.binary).st_mode | stat.S_IXUSR)
        self.base = os.path.join(self.dir, "runs")

    def assert_not_started(self):
        self.assertFalse(os.path.exists(self.marker), "the binary was executed")

    def test_missing_and_non_loopback_binds_are_refused_without_starting(self):
        for bind in ["", "0.0.0.0:21099", "[::]:21099", "192.0.2.7:21099", "localhost:21099", "127.0.0.1",
                     "127.0.0.1:0", "127.0.0.1:70000", ":21099", "10.0.0.1:21099", "[::ffff:192.0.2.1]:21099"]:
            with self.subTest(bind=bind):
                with self.assertRaises(guard.GuardError):
                    guard.start(self.binary, bind, self.base, "t")
                self.assertEqual(guard.main(["start", "--binary", self.binary, "--bind", bind, "--base", self.base,
                                             "--name", "t"]), 2)
        self.assert_not_started()
        self.assertFalse(os.path.exists(self.base), "no data directory was created")

    def test_loopback_forms_are_accepted(self):
        self.assertEqual(guard.parse_bind("127.0.0.1:21030"), ("127.0.0.1", 21030))
        self.assertEqual(guard.parse_bind("127.3.4.5:1"), ("127.3.4.5", 1))
        self.assertEqual(guard.parse_bind("[::1]:21030"), ("::1", 21030))

    def test_settings_the_guard_owns_cannot_be_overridden(self):
        port = free_port()
        for item in ["ANTARES_BIND=0.0.0.0:1026", "ANTARES_DATA_FILE=/tmp/x.db", "HOME=/", "noequals"]:
            with self.subTest(item=item), self.assertRaises(guard.GuardError):
                guard.start(self.binary, f"127.0.0.1:{port}", self.base, "t", extra_env=[item])
        self.assert_not_started()

    def test_a_port_in_use_is_refused_without_starting(self):
        with socket.socket() as busy:
            busy.bind(("127.0.0.1", 0))
            busy.listen()
            port = busy.getsockname()[1]
            with self.assertRaises(guard.GuardError):
                guard.start(self.binary, f"127.0.0.1:{port}", self.base, "t")
        self.assert_not_started()

    def test_start_verifies_health_and_listeners_and_stop_verifies_cleanup(self):
        port = free_port()
        os.environ.pop("FAKE_MARKER", None)
        os.environ["ANTARES_BIND"] = "0.0.0.0:1026"  # an inherited setting must not leak in
        try:
            path = guard.start(self.binary, f"127.0.0.1:{port}", self.base, "ok", expect_commit="fake123")
        finally:
            del os.environ["ANTARES_BIND"]
        with open(path) as f:
            state = json.load(f)
        self.assertEqual(state["health"]["argv"], [], "the binary gets no arguments")
        self.assertEqual(state["health"]["data"], os.path.join(state["workdir"], "data.db"))
        self.assertTrue(state["workdir"].startswith(self.base))
        self.assertEqual(state["listeners"], [f"127.0.0.1:{port}"])
        self.assertEqual(state["sha256"], guard.build_id(self.binary))
        self.assertTrue(guard.port_in_use("127.0.0.1", port))
        stopped = guard.stop(path)
        self.assertTrue(stopped["port_closed"])
        self.assertFalse(guard.port_in_use("127.0.0.1", port))
        self.assertTrue(os.path.exists(os.path.join(state["workdir"], guard.MARKER)), "the data directory is kept")
        # A second stop finds the process gone and the port closed.
        guard.stop(path)

    def test_a_wrong_commit_stops_the_broker(self):
        port = free_port()
        with self.assertRaises(guard.GuardError):
            guard.start(self.binary, f"127.0.0.1:{port}", self.base, "c", expect_commit="other")
        self.assertFalse(guard.port_in_use("127.0.0.1", port), "the broker was stopped")

    def test_stop_refuses_to_signal_a_pid_that_is_not_the_broker(self):
        path = os.path.join(self.dir, "state.json")
        with open(path, "w") as f:
            json.dump({"pid": os.getpid(), "bind": "127.0.0.1:1", "binary": "/nonexistent/antares-core",
                       "argv0": "/nonexistent/antares-core"}, f)
        with self.assertRaises(guard.GuardError):
            guard.stop(path)

    def test_listener_parsing_flags_non_loopback_sockets(self):
        tcp = textwrap.dedent(
            """\
              sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
               0: 0100007F:52D6 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 111 1
               1: 00000000:0402 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 222 1
               2: 0100007F:52D6 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1000        0 333 1
            """
        )
        tcp6 = textwrap.dedent(
            """\
              sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
               0: 00000000000000000000000001000000:52D7 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 444 1
               1: 00000000000000000000000000000000:52D8 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 555 1
            """
        )
        loop = guard.listeners_from_proc([tcp, tcp6], {"111", "444"})
        self.assertEqual([(str(ip), p) for ip, p in loop], [("127.0.0.1", 21206), ("::1", 21207)])
        guard.check_listeners(loop, 21206)
        wild = guard.listeners_from_proc([tcp, tcp6], {"111", "222"})
        with self.assertRaises(guard.GuardError):
            guard.check_listeners(wild, 21206)
        with self.assertRaises(guard.GuardError):
            guard.check_listeners(guard.listeners_from_proc([tcp6], {"555"}), 21208)
        lsof = "p123\nf7\nn127.0.0.1:21206\nf8\nn*:1026\n"
        with self.assertRaises(guard.GuardError):
            guard.check_listeners(guard.listeners_from_lsof(lsof), 21206)
        guard.check_listeners(guard.listeners_from_lsof("p1\nf3\nn[::1]:21206\n"), 21206)

    def test_compose_publication_rules(self):
        ok = [{"Name": "/s", "HostConfig": {"NetworkMode": "proj_default",
               "PortBindings": {"9090/tcp": [{"HostIp": "127.0.0.1", "HostPort": "29190"}]}}},
              {"Name": "/pg", "HostConfig": {"NetworkMode": "proj_default", "PortBindings": {}}}]
        self.assertEqual(guard.compose_violations(ok), [])
        bad = [{"Name": "/s", "HostConfig": {"PortBindings": {"9090/tcp": [{"HostIp": "", "HostPort": "9090"}]}}},
               {"Name": "/w", "HostConfig": {"PortBindings": {"80/tcp": [{"HostIp": "0.0.0.0", "HostPort": "80"}]}}},
               {"Name": "/h", "HostConfig": {"NetworkMode": "host"}}]
        self.assertEqual(len(guard.compose_violations(bad)), 3)


if __name__ == "__main__":
    unittest.main()
