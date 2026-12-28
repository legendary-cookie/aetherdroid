"""Unit tests for AetherAgentClient (loopback guard, error parsing, REST contract)."""

import http.server
import json
import threading
import unittest

from aetherdroid_agent import AetherAgentClient, AetherAgentError


class _FakeAgentHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):  # noqa: A002
        pass

    def do_GET(self):  # noqa: N802
        if self.headers.get("Authorization") != "Bearer test-token-1234":
            self.send_response(401)
            self.end_headers()
            self.wfile.write(b'{"ok":false,"error":"unauthorized"}')
            return
        if self.path == "/agent/v1/status":
            body = json.dumps({"enabled": True, "emergency_stop_active": False}).encode()
        elif self.path == "/agent/v1/instances":
            body = json.dumps({"ok": True, "instances": [{"instance_id": "abc"}]}).encode()
        else:
            body = b'{"ok":true}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", "0"))
        _ = self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"ok":true,"emergency_stop_active":true}')


class _RedirectingHandler(http.server.BaseHTTPRequestHandler):
    received_redirect_target = False

    def log_message(self, format, *args):  # noqa: A002
        pass

    def do_GET(self):  # noqa: N802
        if self.path == "/agent/v1/status":
            self.send_response(302)
            self.send_header("Location", "http://example.invalid/steal-token")
            self.end_headers()
            return
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"{}")


class TestAetherAgentClient(unittest.TestCase):
    def test_rejects_non_loopback_and_unsafe_urls(self):
        with self.assertRaises(ValueError):
            AetherAgentClient("http://192.168.1.50:47390", "tok")
        with self.assertRaises(ValueError):
            AetherAgentClient("file:///etc/passwd", "tok")
        with self.assertRaises(ValueError):
            AetherAgentClient("http://user:pass@127.0.0.1:47390", "tok")
        c = AetherAgentClient("http://127.0.0.1:47390", "tok")
        with self.assertRaises(ValueError):
            c._request("GET", "//evil.example/leak")

    def test_refuses_http_redirects_protecting_bearer_token(self):
        srv = http.server.HTTPServer(("127.0.0.1", 0), _RedirectingHandler)
        port = srv.server_address[1]
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            client = AetherAgentClient(f"http://127.0.0.1:{port}", "secret-bearer-token")
            with self.assertRaises(AetherAgentError) as ctx:
                client.status()
            self.assertEqual(ctx.exception.status, 302)
            self.assertIn("redirect", ctx.exception.message.lower())
        finally:
            srv.shutdown()
            srv.server_close()

    def test_roundtrip_and_auth_error(self):
        srv = http.server.HTTPServer(("127.0.0.1", 0), _FakeAgentHandler)
        port = srv.server_address[1]
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            client = AetherAgentClient(f"http://127.0.0.1:{port}", "test-token-1234")
            self.assertTrue(client.status()["enabled"])
            self.assertEqual(client.list_instances()[0]["instance_id"], "abc")
            self.assertTrue(client.emergency_stop()["emergency_stop_active"])

            bad = AetherAgentClient(f"http://127.0.0.1:{port}", "wrong")
            with self.assertRaises(AetherAgentError) as ctx:
                bad.list_instances()
            self.assertEqual(ctx.exception.status, 401)
        finally:
            srv.shutdown()
            srv.server_close()


if __name__ == "__main__":
    unittest.main()
