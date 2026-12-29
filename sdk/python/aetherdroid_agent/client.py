"""Typed stdlib-only Python client for AetherDroid's loopback Aether Agent REST API."""

from __future__ import annotations

import json
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Dict, List, Optional


class AetherAgentError(RuntimeError):
    """Raised when the Aether Agent daemon rejects or fails a request."""

    def __init__(self, status: int, message: str) -> None:
        super().__init__(f"HTTP {status}: {message}")
        self.status = status
        self.message = message


_LOOPBACK_HOSTS = frozenset(("127.0.0.1", "localhost", "::1"))


class _NoRedirectHandler(urllib.request.HTTPRedirectHandler):
    """Refuses every HTTP redirect so bearer credentials can NEVER be forwarded off-loopback."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):  # type: ignore[override]
        raise AetherAgentError(
            code,
            f"Refusing HTTP redirect ({code}) on authenticated loopback client",
        )


def _validate_loopback_url(url: str) -> None:
    parsed = urllib.parse.urlsplit(url)
    if parsed.scheme not in ("http", "https"):
        raise ValueError(f"Refusing unsupported URL scheme `{parsed.scheme}` in `{url}`")
    if parsed.username is not None or parsed.password is not None:
        raise ValueError("Refusing URL containing embedded userinfo credentials")
    if parsed.hostname not in _LOOPBACK_HOSTS:
        raise ValueError(
            f"Refusing non-loopback Aether Agent URL `{url}` by default safety policy"
        )


class AetherAgentClient:
    """Loopback-only HTTP client for Aether Agent (`127.0.0.1`)."""

    def __init__(
        self,
        base_url: str,
        token: str,
        timeout_secs: float = 15.0,
    ) -> None:
        _validate_loopback_url(base_url)
        self.base_url = base_url.rstrip("/")
        self._token = token
        self.timeout_secs = timeout_secs
        # Disable environment-derived HTTP(S) proxies and all HTTP redirects.
        self._opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            _NoRedirectHandler(),
        )

    def _request(
        self,
        method: str,
        path: str,
        payload: Optional[Dict[str, Any]] = None,
    ) -> Dict[str, Any]:
        if not path.startswith("/") or path.startswith("//"):
            raise ValueError(f"API path must be a single-slash relative path, got `{path}`")
        url = f"{self.base_url}{path}"
        _validate_loopback_url(url)
        headers = {
            "Authorization": f"Bearer {self._token}",
            "Accept": "application/json",
        }
        data = None
        if payload is not None:
            data = json.dumps(payload).encode("utf-8")
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with self._opener.open(req, timeout=self.timeout_secs) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            body = exc.read().decode("utf-8", errors="replace")
            try:
                msg = json.loads(body).get("error", body)
            except ValueError:
                msg = body
            raise AetherAgentError(exc.code, msg) from None

    def status(self) -> Dict[str, Any]:
        return self._request("GET", "/agent/v1/status")

    def list_instances(self) -> List[Dict[str, Any]]:
        return self._request("GET", "/agent/v1/instances").get("instances", [])

    def list_apps(self, instance_id: str) -> List[Dict[str, Any]]:
        return self._request("GET", f"/agent/v1/instances/{instance_id}/apps").get("apps", [])

    def launch_app(self, instance_id: str, package_name: str) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/agent/v1/instances/{instance_id}/apps/launch",
            {"package_name": package_name},
        )

    def install_apk(self, instance_id: str, apk_path: str) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/agent/v1/instances/{instance_id}/apps/install",
            {"apk_path": apk_path},
        )

    def capture_screen(self, instance_id: str) -> Dict[str, Any]:
        return self._request("GET", f"/agent/v1/instances/{instance_id}/screen")

    def read_accessibility_tree(self, instance_id: str) -> List[Dict[str, Any]]:
        return self._request("GET", f"/agent/v1/instances/{instance_id}/accessibility").get(
            "nodes", []
        )

    def tap(self, instance_id: str, x: int, y: int) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/agent/v1/instances/{instance_id}/input",
            {
                "kind": "touch_batch",
                "points": [
                    {"pointer_id": 0, "x": x, "y": y, "pressure": 255, "phase": "down"},
                    {"pointer_id": 0, "x": x, "y": y, "pressure": 0, "phase": "up"},
                ],
            },
        )

    def swipe(
        self,
        instance_id: str,
        x1: int,
        y1: int,
        x2: int,
        y2: int,
        duration_ms: int = 200,
    ) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/agent/v1/instances/{instance_id}/input",
            {
                "kind": "swipe",
                "x1": x1,
                "y1": y1,
                "x2": x2,
                "y2": y2,
                "duration_ms": duration_ms,
            },
        )

    def check_app_health(self, instance_id: str, package_name: str) -> Dict[str, Any]:
        q = urllib.parse.urlencode({"package_name": package_name})
        return self._request("GET", f"/agent/v1/instances/{instance_id}/health?{q}").get(
            "health", {}
        )

    def recover_app(self, instance_id: str, package_name: str) -> Dict[str, Any]:
        return self._request(
            "POST",
            f"/agent/v1/instances/{instance_id}/recover",
            {"package_name": package_name},
        ).get("health", {})

    def run_workflow(self, workflow: Dict[str, Any]) -> Dict[str, Any]:
        return self._request("POST", "/agent/v1/workflows/run", workflow).get("report", {})

    def emergency_stop(self) -> Dict[str, Any]:
        return self._request("POST", "/agent/v1/emergency-stop", {})

    def reset_emergency_stop(self) -> Dict[str, Any]:
        return self._request("POST", "/agent/v1/emergency-stop/reset", {})

    def audit_log(self) -> List[Dict[str, Any]]:
        return self._request("GET", "/agent/v1/audit").get("entries", [])
