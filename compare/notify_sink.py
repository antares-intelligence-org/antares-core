#!/usr/bin/env python3
"""Tiny notification receiver used by the comparison harness.

Every POST is stored in memory under its path (for example /scorpio or /antares).
GET /<path> returns the JSON list of received notifications, DELETE /<path> clears it.
GET /ctx/<name> serves a JSON-LD context from compare/fixtures (so both brokers can resolve
the same test @context by URL). Standard library only.
"""
import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

FIXTURES = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fixtures")
RECEIVED = {}
LOCK = threading.Lock()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _send(self, code, body=b""):
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length)
        try:
            body = json.loads(raw or b"null")
        except ValueError:
            body = {"unparsable": raw.decode("utf-8", "replace")}
        entry = {"headers": {k.lower(): v for k, v in self.headers.items()}, "body": body}
        with LOCK:
            RECEIVED.setdefault(self.path, []).append(entry)
        self._send(200)

    def do_GET(self):
        if self.path.startswith("/ctx/"):
            name = os.path.basename(self.path[len("/ctx/"):])
            path = os.path.join(FIXTURES, name)
            if not os.path.isfile(path):
                self._send(404)
                return
            with open(path, "rb") as fh:
                body = fh.read()
            self.send_response(200)
            self.send_header("Content-Type", "application/ld+json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        with LOCK:
            data = RECEIVED.get(self.path, [])
            self._send(200, json.dumps(data).encode())

    def do_DELETE(self):
        with LOCK:
            RECEIVED.pop(self.path, None)
        self._send(204)


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 9999
    ThreadingHTTPServer(("0.0.0.0", port), Handler).serve_forever()
