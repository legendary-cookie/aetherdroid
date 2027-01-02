#!/usr/bin/env python3
"""
AetherLink Physical Samsung Galaxy S22 Ultra Synthetic Media E2E Verification Harness.

SCOPE & HONESTY LABEL:
    **synthetic media transport — not live emulator streaming**

This script exercises the real Android AetherLink companion app (`dev.aetherdroid.link`)
running on a physical Samsung Galaxy S22 Ultra (`R5CT43RHBYV`) over an `adb reverse`
bridge against a local self-signed ECDSA P-256 HTTPS server backed by real `ffmpeg`:
  - Video: `-f lavfi -i testsrc2=size=1280x720:rate=30` -> H.264 Baseline Annex-B
  - Audio: `-f lavfi -i sine=frequency=440` -> 48 kHz stereo S16LE framed in 24-byte `AETH` packets
  - Control/Input: `/api/v1/health`, `/api/v1/link/pair`, `/api/v1/link/complete`,
    `/api/v1/ping`, `/api/v1/instances`, `/api/v1/instances/{id}/touch`, `/swipe`,
    `/key`, `/release-inputs`, `/clipboard`, `/api/v1/link/quality`.

Zero host VMs are launched. All measurements are strictly labeled:
    `synthetic media transport — not live emulator streaming`.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import http.server
import json
import os
import re
import secrets
import shutil
import socket
import ssl
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Any

LABEL = "synthetic media transport — not live emulator streaming"

DEFAULT_ADB = r"C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\android-sdk\platform-tools\adb.exe"
DEFAULT_FFMPEG = r"C:\Users\Zhen Li\AppData\Local\Microsoft\WinGet\Links\ffmpeg.exe"
DEFAULT_SERIAL = "R5CT43RHBYV"
DEFAULT_PACKAGE = "dev.aetherdroid.link"
DEFAULT_ACTIVITY = "dev.aetherdroid.link/.MainActivity"
DEFAULT_SCREENSHOT = (
    r"C:\Users\Zhen Li\.gemini\antigravity\brain\b15e5ed3-3638-4881-b960-232f6c24326e"
    r"\screenshots\v10_s22ultra_synthetic_h264_stream.png"
)

AUDIO_HEADER_MAGIC = b"AETH"
AUDIO_CODEC_PCM_S16LE_48K_STEREO = 1
AUDIO_FRAME_BYTES = 3840  # 48000 Hz * 2 ch * 2 bytes * 0.020 s
AUDIO_FRAME_US = 20_000


def monotonic_us() -> int:
    return int(time.monotonic() * 1_000_000)


def utc_now_iso() -> str:
    return dt.datetime.now(dt.timezone.utc).isoformat()


def find_openssl() -> str | None:
    candidates = [
        shutil.which("openssl"),
        r"C:\Program Files\Git\usr\bin\openssl.exe",
        r"C:\Program Files\Git\mingw64\bin\openssl.exe",
    ]
    for cand in candidates:
        if cand and os.path.isfile(cand):
            return cand
    return None


def generate_ecdsa_p256_cert(tmp_dir: Path) -> tuple[Path, Path, str]:
    """Generate a self-signed ECDSA P-256 cert/key and return (cert_pem, key_pem, sha256_der_hex)."""
    cert_path = tmp_dir / "synthetic_server.crt"
    key_path = tmp_dir / "synthetic_server.key"

    openssl_bin = find_openssl()
    if openssl_bin:
        subprocess.run(
            [openssl_bin, "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", str(key_path)],
            check=True,
            capture_output=True,
        )
        subprocess.run(
            [
                openssl_bin,
                "req",
                "-new",
                "-x509",
                "-key",
                str(key_path),
                "-out",
                str(cert_path),
                "-days",
                "1",
                "-subj",
                "/CN=127.0.0.1",
                "-addext",
                "subjectAltName=IP:127.0.0.1,DNS:localhost",
            ],
            check=True,
            capture_output=True,
        )
        cert_pem = cert_path.read_text(encoding="ascii")
        cert_der = ssl.PEM_cert_to_DER_cert(cert_pem)
        sha256_pin = hashlib.sha256(cert_der).hexdigest().lower()
        return cert_path, key_path, sha256_pin

    # Fallback to Python `cryptography` if openssl CLI is unavailable
    import ipaddress
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.x509.oid import NameOID

    key = ec.generate_private_key(ec.SECP256R1())
    subject = issuer = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "127.0.0.1")])
    now = dt.datetime.now(dt.timezone.utc)
    cert = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(issuer)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - dt.timedelta(minutes=5))
        .not_valid_after(now + dt.timedelta(days=1))
        .add_extension(
            x509.SubjectAlternativeName(
                [x509.IPAddress(ipaddress.IPv4Address("127.0.0.1")), x509.DNSName("localhost")]
            ),
            critical=False,
        )
        .sign(key, hashes.SHA256())
    )
    key_path.write_bytes(
        key.private_bytes(
            encoding=serialization.Encoding.PEM,
            format=serialization.PrivateFormat.PKCS8,
            encryption_algorithm=serialization.NoEncryption(),
        )
    )
    cert_pem_bytes = cert.public_bytes(serialization.Encoding.PEM)
    cert_path.write_bytes(cert_pem_bytes)
    cert_der = cert.public_bytes(serialization.Encoding.DER)
    sha256_pin = hashlib.sha256(cert_der).hexdigest().lower()
    return cert_path, key_path, sha256_pin


class AnnexBScanner:
    """Stateful Annex-B start code counter across arbitrary chunk boundaries."""

    def __init__(self) -> None:
        self._carry = b""
        self.start_codes = 0
        self.sps = 0
        self.pps = 0
        self.idr = 0
        self.non_idr = 0

    def feed(self, chunk: bytes) -> None:
        buf = self._carry + chunk
        n = len(buf)
        i = 0
        limit = n - 4
        while i < limit:
            if buf[i] == 0 and buf[i + 1] == 0:
                if buf[i + 2] == 0 and buf[i + 3] == 1:
                    self._count_nal(buf[i + 4] & 0x1F)
                    i += 4
                    continue
                if buf[i + 2] == 1:
                    self._count_nal(buf[i + 3] & 0x1F)
                    i += 3
                    continue
            i += 1
        self._carry = buf[i:]

    def _count_nal(self, nal_type: int) -> None:
        self.start_codes += 1
        if nal_type == 7:
            self.sps += 1
        elif nal_type == 8:
            self.pps += 1
        elif nal_type == 5:
            self.idr += 1
        elif nal_type == 1:
            self.non_idr += 1


class SyntheticServerState:
    def __init__(self, ffmpeg_path: str, instance_id: str = "synth-01") -> None:
        self.ffmpeg_path = ffmpeg_path
        self.instance_id = instance_id
        self.lock = threading.Lock()
        self.stop_event = threading.Event()
        self.pair_code = f"{secrets.randbelow(900000) + 100000}"
        self.session_token = f"synth_tok_{secrets.token_hex(16)}"

        self.health_hits = 0
        self.pair_init_hits = 0
        self.pair_complete_hits = 0
        self.ping_hits = 0
        self.instances_hits = 0
        self.monitors_hits = 0
        self.jpeg_fallback_hits = 0
        self.auth_failures = 0

        self.paired_devices: list[dict[str, Any]] = []
        self.quality_reports: list[dict[str, Any]] = []
        self.input_events: list[dict[str, Any]] = []
        self.video_streams: list[dict[str, Any]] = []
        self.audio_streams: list[dict[str, Any]] = []
        self.unique_nonces: set[str] = set()
        self.active_procs: set[subprocess.Popen[bytes]] = set()
        self.active_sockets: set[socket.socket] = set()

    def register_proc(self, proc: subprocess.Popen[bytes]) -> None:
        with self.lock:
            self.active_procs.add(proc)

    def unregister_proc(self, proc: subprocess.Popen[bytes]) -> None:
        with self.lock:
            self.active_procs.discard(proc)

    def register_socket(self, sock: socket.socket) -> None:
        with self.lock:
            self.active_sockets.add(sock)

    def unregister_socket(self, sock: socket.socket) -> None:
        with self.lock:
            self.active_sockets.discard(sock)

    def terminate_all_streams(self) -> None:
        self.stop_event.set()
        with self.lock:
            procs = list(self.active_procs)
            socks = list(self.active_sockets)
        for p in procs:
            try:
                p.terminate()
            except OSError:
                pass
        for s in socks:
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            try:
                s.close()
            except OSError:
                pass
        deadline = time.monotonic() + 3.0
        for p in procs:
            rem = max(0.1, deadline - time.monotonic())
            try:
                p.wait(timeout=rem)
            except subprocess.TimeoutExpired:
                try:
                    p.kill()
                    p.wait(timeout=1.0)
                except OSError:
                    pass
            self.unregister_proc(p)

    def snapshot(self) -> dict[str, Any]:
        with self.lock:
            return {
                "label": LABEL,
                "health_hits": self.health_hits,
                "pair_init_hits": self.pair_init_hits,
                "pair_complete_hits": self.pair_complete_hits,
                "paired_devices": list(self.paired_devices),
                "ping_hits": self.ping_hits,
                "instances_hits": self.instances_hits,
                "monitors_hits": self.monitors_hits,
                "jpeg_fallback_hits": self.jpeg_fallback_hits,
                "auth_failures": self.auth_failures,
                "unique_nonces_seen": len(self.unique_nonces),
                "quality_reports_count": len(self.quality_reports),
                "video_streams": [dict(v) for v in self.video_streams],
                "audio_streams": [dict(a) for a in self.audio_streams],
                "input_events": [dict(e) for e in self.input_events],
                "residual_active_ffmpeg": len(self.active_procs),
            }


def make_handler(state: SyntheticServerState) -> type[http.server.BaseHTTPRequestHandler]:
    class SyntheticAetherHandler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
            # Keep stdout structured; print only notable events from explicit helpers
            pass

        def _send_json(self, code: int, obj: Any) -> None:
            raw = json.dumps(obj).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(raw)
            self.wfile.flush()

        def _read_json_body(self) -> dict[str, Any]:
            length = int(self.headers.get("Content-Length", "0") or "0")
            if length <= 0:
                return {}
            raw = self.rfile.read(length)
            try:
                parsed = json.loads(raw.decode("utf-8"))
                return parsed if isinstance(parsed, dict) else {"raw": parsed}
            except json.JSONDecodeError:
                return {"raw_text": raw.decode("utf-8", errors="replace")}

        def _check_auth(self) -> tuple[bool, str]:
            auth = self.headers.get("Authorization", "")
            nonce = self.headers.get("X-Aether-Nonce", "")
            if nonce:
                with state.lock:
                    state.unique_nonces.add(nonce)
            if auth != f"Bearer {state.session_token}":
                with state.lock:
                    state.auth_failures += 1
                self._send_json(401, {"error": "unauthorized"})
                return False, nonce
            return True, nonce

        def _write_chunk(self, data: bytes) -> None:
            if not data:
                return
            header = f"{len(data):x}\r\n".encode("ascii")
            self.wfile.write(header)
            self.wfile.write(data)
            self.wfile.write(b"\r\n")
            self.wfile.flush()

        def do_GET(self) -> None:  # noqa: N802
            parsed = urllib.parse.urlsplit(self.path)
            path = parsed.path

            if path == "/api/v1/health":
                with state.lock:
                    state.health_hits += 1
                self._send_json(200, {"ok": True, "status": "ok", "label": LABEL})
                return

            ok, nonce = self._check_auth()
            if not ok:
                return

            if path == "/api/v1/ping":
                with state.lock:
                    state.ping_hits += 1
                self._send_json(200, {"ok": True, "hw_encoder": "synthetic-libx264-baseline"})
                return

            if path == "/api/v1/instances":
                with state.lock:
                    state.instances_hits += 1
                self._send_json(
                    200,
                    [
                        {
                            "config": {
                                "id": state.instance_id,
                                "name": "Synthetic H264 720p30",
                                "mode": "gaming",
                                "vcpus": 4,
                                "ram_mb": 4096,
                                "display": {"width": 1280, "height": 720},
                            },
                            "metrics": {
                                "state": "running",
                                "ram_rss_mb": 512.0,
                            },
                        }
                    ],
                )
                return

            if path == "/api/v1/link/monitors":
                with state.lock:
                    state.monitors_hits += 1
                self._send_json(
                    200,
                    [
                        {
                            "index": 0,
                            "name": "Synthetic Monitor",
                            "width": 1280,
                            "height": 720,
                            "primary": True,
                        }
                    ],
                )
                return

            if path == f"/api/v1/instances/{state.instance_id}/screen.jpg":
                with state.lock:
                    state.jpeg_fallback_hits += 1
                self._send_json(404, {"error": "synthetic_no_jpeg_fallback"})
                return

            if path == f"/api/v1/instances/{state.instance_id}/stream.h264":
                self._serve_video_h264(parsed.query, nonce)
                return

            if path == f"/api/v1/instances/{state.instance_id}/stream.audio":
                self._serve_audio_aeth(nonce)
                return

            self._send_json(404, {"error": f"unknown GET endpoint: {path}"})

        def do_POST(self) -> None:  # noqa: N802
            parsed = urllib.parse.urlsplit(self.path)
            path = parsed.path
            body = self._read_json_body()

            if path == "/api/v1/link/pair":
                with state.lock:
                    state.pair_init_hits += 1
                    code = state.pair_code
                self._send_json(200, {"code": code, "expires_in_secs": 300, "label": LABEL})
                return

            if path == "/api/v1/link/complete":
                code = str(body.get("code", "")).strip()
                if code != state.pair_code:
                    self._send_json(401, {"error": "invalid_pairing_code"})
                    return
                with state.lock:
                    state.pair_complete_hits += 1
                    state.paired_devices.append(
                        {
                            "device_name": body.get("device_name", "unknown"),
                            "platform": body.get("platform", "unknown"),
                            "ts_utc": utc_now_iso(),
                        }
                    )
                    tok = state.session_token
                self._send_json(
                    200,
                    {
                        "device": {
                            "device_id": "synth-s22ultra-01",
                            "role": "controller",
                        },
                        "session_token": tok,
                    },
                )
                return

            ok, nonce = self._check_auth()
            if not ok:
                return

            if path == "/api/v1/link/quality":
                with state.lock:
                    state.quality_reports.append({"payload": body, "ts_utc": utc_now_iso()})
                self._send_json(200, {"ok": True})
                return

            inst_prefix = f"/api/v1/instances/{state.instance_id}/"
            if path.startswith(inst_prefix):
                action = path[len(inst_prefix) :]
                if action in ("touch", "swipe", "key", "input", "clipboard", "gamepad"):
                    with state.lock:
                        state.input_events.append(
                            {
                                "endpoint": action,
                                "payload": body,
                                "nonce": nonce,
                                "ts_mono": round(time.monotonic(), 4),
                                "ts_utc": utc_now_iso(),
                            }
                        )
                    self._send_json(200, {"ok": True, "transport": "synthetic"})
                    return
                if action == "release-inputs":
                    with state.lock:
                        state.input_events.append(
                            {
                                "endpoint": "release-inputs",
                                "payload": body,
                                "nonce": nonce,
                                "ts_mono": round(time.monotonic(), 4),
                                "ts_utc": utc_now_iso(),
                            }
                        )
                    self._send_json(200, {"released": True})
                    return

            self._send_json(404, {"error": f"unknown POST endpoint: {path}"})

        def _serve_video_h264(self, query: str, nonce: str) -> None:
            stream_clock_us = monotonic_us()
            rec: dict[str, Any] = {
                "started_utc": utc_now_iso(),
                "ended_utc": None,
                "query": query,
                "nonce": nonce,
                "stream_clock_us": stream_clock_us,
                "bytes_sent": 0,
                "chunks_sent": 0,
                "nal_start_codes": 0,
                "sps_nals": 0,
                "pps_nals": 0,
                "idr_nals": 0,
                "non_idr_nals": 0,
                "error": None,
            }
            with state.lock:
                state.video_streams.append(rec)

            cmd = [
                state.ffmpeg_path,
                "-hide_banner",
                "-loglevel",
                "error",
                "-re",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=30",
                "-c:v",
                "libx264",
                "-profile:v",
                "baseline",
                "-level",
                "3.1",
                "-pix_fmt",
                "yuv420p",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-g",
                "30",
                "-keyint_min",
                "30",
                "-sc_threshold",
                "0",
                "-x264-params",
                "repeat-headers=1:annexb=1:aud=0:sliced-threads=0:slices=1",
                "-b:v",
                "3000k",
                "-maxrate",
                "3500k",
                "-bufsize",
                "1500k",
                "-f",
                "h264",
                "pipe:1",
            ]
            proc = subprocess.Popen(
                cmd,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                bufsize=0,
            )
            state.register_proc(proc)
            state.register_socket(self.connection)
            scanner = AnnexBScanner()
            try:
                self.send_response(200)
                self.send_header("Content-Type", "video/h264")
                self.send_header("Cache-Control", "no-store")
                self.send_header("Transfer-Encoding", "chunked")
                self.send_header("Connection", "close")
                self.send_header("X-Aether-Stream-Transport", "synthetic-ffmpeg-https-adb-reverse")
                self.send_header("X-Aether-Stream-Encoder", "synthetic-libx264-baseline")
                self.send_header("X-Aether-Stream-Clock-Us", str(stream_clock_us))
                self.end_headers()
                self.wfile.flush()

                assert proc.stdout is not None
                fd = proc.stdout.fileno()
                while not state.stop_event.is_set():
                    chunk = os.read(fd, 16384)
                    if not chunk:
                        break
                    scanner.feed(chunk)
                    self._write_chunk(chunk)
                    with state.lock:
                        rec["bytes_sent"] += len(chunk)
                        rec["chunks_sent"] += 1
                        rec["nal_start_codes"] = scanner.start_codes
                        rec["sps_nals"] = scanner.sps
                        rec["pps_nals"] = scanner.pps
                        rec["idr_nals"] = scanner.idr
                        rec["non_idr_nals"] = scanner.non_idr
                try:
                    self.wfile.write(b"0\r\n\r\n")
                    self.wfile.flush()
                except OSError:
                    pass
            except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, ssl.SSLError, OSError):
                pass
            except Exception as exc:  # noqa: BLE001
                with state.lock:
                    rec["error"] = repr(exc)
            finally:
                state.unregister_socket(self.connection)
                try:
                    proc.terminate()
                    proc.wait(timeout=2.0)
                except Exception:  # noqa: BLE001
                    try:
                        proc.kill()
                        proc.wait(timeout=1.0)
                    except Exception:  # noqa: BLE001
                        pass
                state.unregister_proc(proc)
                with state.lock:
                    rec["ended_utc"] = utc_now_iso()

        def _serve_audio_aeth(self, nonce: str) -> None:
            audio_start_us = monotonic_us()
            rec: dict[str, Any] = {
                "started_utc": utc_now_iso(),
                "ended_utc": None,
                "nonce": nonce,
                "source": "synthetic-ffmpeg-sine440",
                "bytes_sent": 0,
                "aeth_frames_sent": 0,
                "error": None,
            }
            with state.lock:
                state.audio_streams.append(rec)

            # Audio frames are explicitly paced at exact 20 ms cadence below (do not double-throttle with -re)
            cmd = [
                state.ffmpeg_path,
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-ac",
                "2",
                "-ar",
                "48000",
                "-f",
                "s16le",
                "pipe:1",
            ]
            proc = subprocess.Popen(
                cmd,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                bufsize=0,
            )
            state.register_proc(proc)
            state.register_socket(self.connection)
            try:
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Cache-Control", "no-store")
                self.send_header("Transfer-Encoding", "chunked")
                self.send_header("Connection", "close")
                self.send_header("X-Aether-Audio-Source", "synthetic-ffmpeg-sine440")
                self.end_headers()
                self.wfile.flush()

                assert proc.stdout is not None
                fd = proc.stdout.fileno()
                pcm_buf = bytearray()
                seq = 0
                next_send_mono = time.monotonic()
                while not state.stop_event.is_set():
                    raw = os.read(fd, 8192)
                    if not raw:
                        break
                    pcm_buf.extend(raw)
                    while len(pcm_buf) >= AUDIO_FRAME_BYTES and not state.stop_event.is_set():
                        frame_pcm = bytes(pcm_buf[:AUDIO_FRAME_BYTES])
                        del pcm_buf[:AUDIO_FRAME_BYTES]
                        now_mono = time.monotonic()
                        # Smooth out ffmpeg's initial startup audio burst to true 20 ms live capture cadence
                        if next_send_mono > now_mono:
                            sleep_s = next_send_mono - now_mono
                            if state.stop_event.wait(sleep_s):
                                break
                            now_mono = time.monotonic()
                        elif now_mono - next_send_mono > 0.1:
                            next_send_mono = now_mono
                        next_send_mono += AUDIO_FRAME_US / 1_000_000.0
                        pts_us = int(now_mono * 1_000_000)
                        hdr = struct.pack(
                            "<4sIQHHI",
                            AUDIO_HEADER_MAGIC,
                            seq,
                            pts_us,
                            AUDIO_CODEC_PCM_S16LE_48K_STEREO,
                            0,
                            len(frame_pcm),
                        )
                        packet = hdr + frame_pcm
                        self._write_chunk(packet)
                        seq += 1
                        with state.lock:
                            rec["aeth_frames_sent"] = seq
                            rec["bytes_sent"] += len(packet)
                try:
                    self.wfile.write(b"0\r\n\r\n")
                    self.wfile.flush()
                except OSError:
                    pass
            except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, ssl.SSLError, OSError):
                pass
            except Exception as exc:  # noqa: BLE001
                with state.lock:
                    rec["error"] = repr(exc)
            finally:
                state.unregister_socket(self.connection)
                try:
                    proc.terminate()
                    proc.wait(timeout=2.0)
                except Exception:  # noqa: BLE001
                    try:
                        proc.kill()
                        proc.wait(timeout=1.0)
                    except Exception:  # noqa: BLE001
                        pass
                state.unregister_proc(proc)
                with state.lock:
                    rec["ended_utc"] = utc_now_iso()

    return SyntheticAetherHandler


class ThreadingHTTPSServer(http.server.ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def run_adb(adb_path: str, serial: str, args: list[str], check: bool = True, timeout: float = 15.0) -> subprocess.CompletedProcess[str]:
    cmd = [adb_path, "-s", serial, *args]
    return subprocess.run(cmd, check=check, capture_output=True, text=True, timeout=timeout)


def dump_ui_bounds(adb_path: str, serial: str, target_texts: list[str]) -> dict[str, tuple[int, int]]:
    """Use uiautomator dump to locate center coordinates of Compose overlay controls cleanly."""
    dump_path = "/sdcard/aetherlink_synth_ui.xml"
    res = run_adb(adb_path, serial, ["shell", f"uiautomator dump {dump_path} && cat {dump_path}; rm -f {dump_path}"], check=False, timeout=15.0)
    out = res.stdout or ""
    xml_start = out.find("<?xml")
    if xml_start < 0:
        return {}
    xml_text = out[xml_start:]
    found: dict[str, tuple[int, int]] = {}
    bounds_re = re.compile(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]")
    try:
        root = ET.fromstring(xml_text)
    except ET.ParseError:
        return {}
    for node in root.iter("node"):
        txt = (node.attrib.get("text") or "").strip()
        desc = (node.attrib.get("content-desc") or "").strip()
        bounds = node.attrib.get("bounds") or ""
        m = bounds_re.match(bounds)
        if not m:
            continue
        cx = (int(m.group(1)) + int(m.group(3))) // 2
        cy = (int(m.group(2)) + int(m.group(4))) // 2
        for wanted in target_texts:
            if wanted not in found and (txt == wanted or desc == wanted):
                found[wanted] = (cx, cy)
    return found


def https_json_call(url: str, cert_pem: Path, method: str = "GET", body: dict[str, Any] | None = None) -> dict[str, Any]:
    ctx = ssl.create_default_context(cafile=str(cert_pem))
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req = urllib.request.Request(
        url,
        data=data,
        method=method,
        headers={"Content-Type": "application/json"} if data is not None else {},
    )
    with urllib.request.urlopen(req, context=ctx, timeout=5.0) as resp:
        return json.loads(resp.read().decode("utf-8"))


def parse_stream_logcat(log_text: str) -> dict[str, Any]:
    video_re = re.compile(
        r"AetherLinkStream:\s+LIVE\s+decoder=(\S+)\s+res=(\d+)x(\d+)\s+fps=(\d+)\s+"
        r"kbps=(\d+)\s+connect_ms=(\d+)\s+first_frame_ms=(\d+)\s+decode_ms=(\d+)\s+"
        r"drops=(\d+)\s+recoveries=(\d+)(?:\s+decoded_frames=(\d+))?"
    )
    audio_re = re.compile(
        r"AetherLinkAudio:\s+LIVE\s+source=(\S+)\s+buf_ms=(\d+)\s+av_offset_ms=(-?\d+)\s+"
        r"plc=(\d+)\s+drops=(\d+)"
    )
    video_samples = []
    for m in video_re.finditer(log_text):
        video_samples.append(
            {
                "decoder": m.group(1),
                "width": int(m.group(2)),
                "height": int(m.group(3)),
                "fps": int(m.group(4)),
                "kbps": int(m.group(5)),
                "connect_ms": int(m.group(6)),
                "first_frame_ms": int(m.group(7)),
                "decode_ms": int(m.group(8)),
                "drops": int(m.group(9)),
                "recoveries": int(m.group(10)),
                "decoded_frames": int(m.group(11)) if m.group(11) is not None else None,
            }
        )
    audio_samples = []
    for m in audio_re.finditer(log_text):
        audio_samples.append(
            {
                "source": m.group(1),
                "buf_ms": int(m.group(2)),
                "av_offset_ms": int(m.group(3)),
                "plc": int(m.group(4)),
                "drops": int(m.group(5)),
            }
        )

    fatal_lines = [
        line.strip()
        for line in log_text.splitlines()
        if "FATAL EXCEPTION" in line or "AndroidRuntime: Process: dev.aetherdroid.link" in line
    ]
    return {
        "video_samples": video_samples,
        "audio_samples": audio_samples,
        "fatal_lines": fatal_lines,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=f"S22 Ultra AetherLink E2E ({LABEL})")
    parser.add_argument("--adb", default=DEFAULT_ADB)
    parser.add_argument("--ffmpeg", default=DEFAULT_FFMPEG)
    parser.add_argument("--serial", default=DEFAULT_SERIAL)
    parser.add_argument("--port", type=int, default=0, help="Local HTTPS port (0 = ephemeral)")
    parser.add_argument("--stream-secs", type=int, default=14, help="Seconds to observe live stream")
    parser.add_argument("--screenshot", default=DEFAULT_SCREENSHOT)
    parser.add_argument("--out-json", default="")
    args = parser.parse_args()

    print(f"=== AetherLink S22 Ultra E2E ({LABEL}) ===")

    if not os.path.isfile(args.adb):
        print(f"ERROR: adb not found at {args.adb}", file=sys.stderr)
        return 2
    if not os.path.isfile(args.ffmpeg):
        print(f"ERROR: ffmpeg not found at {args.ffmpeg}", file=sys.stderr)
        return 2

    # 1. Verify physical S22 Ultra is online
    dev_state = run_adb(args.adb, args.serial, ["get-state"]).stdout.strip()
    if dev_state != "device":
        print(f"ERROR: device {args.serial} state is '{dev_state}', expected 'device'", file=sys.stderr)
        return 2

    phone_model = run_adb(args.adb, args.serial, ["shell", "getprop", "ro.product.model"]).stdout.strip()
    phone_android = run_adb(args.adb, args.serial, ["shell", "getprop", "ro.build.version.release"]).stdout.strip()
    wm_size = run_adb(args.adb, args.serial, ["shell", "wm", "size"]).stdout.strip()
    print(f"Device: {args.serial} ({phone_model}, Android {phone_android}, {wm_size})")

    # Wake display and dismiss keyguard so SurfaceView actively renders
    run_adb(args.adb, args.serial, ["shell", "input keyevent KEYCODE_WAKEUP && wm dismiss-keyguard"], check=False)

    tmp_dir_obj = tempfile.TemporaryDirectory(prefix="aetherlink_synth_e2e_")
    tmp_dir = Path(tmp_dir_obj.name)
    server: ThreadingHTTPSServer | None = None
    server_thread: threading.Thread | None = None
    state = SyntheticServerState(ffmpeg_path=args.ffmpeg)
    reverse_wired = False

    try:
        # 2. Generate ephemeral ECDSA P-256 certificate + SHA-256 DER pin
        cert_path, key_path, cert_pin = generate_ecdsa_p256_cert(tmp_dir)
        print(f"Generated ECDSA P-256 self-signed cert | SHA-256 pin={cert_pin}")

        # 3. Start local HTTPS server
        server = ThreadingHTTPSServer(("127.0.0.1", args.port), make_handler(state))
        actual_port = server.server_address[1]
        ssl_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ssl_ctx.minimum_version = ssl.TLSVersion.TLSv1_2
        ssl_ctx.load_cert_chain(certfile=str(cert_path), keyfile=str(key_path))
        server.socket = ssl_ctx.wrap_socket(server.socket, server_side=True)

        server_thread = threading.Thread(target=server.serve_forever, name="SyntheticHTTPS", daemon=True)
        server_thread.start()
        base_url = f"https://127.0.0.1:{actual_port}"
        print(f"HTTPS server listening on {base_url} ({LABEL})")

        # 4. Self-check /api/v1/health & /api/v1/link/pair over ECDSA P-256 TLS
        health_resp = https_json_call(f"{base_url}/api/v1/health", cert_path)
        pair_resp = https_json_call(f"{base_url}/api/v1/link/pair", cert_path, method="POST", body={"role": "controller"})
        pair_code = str(pair_resp["code"])
        print(f"Preflight HTTPS OK: health={health_resp.get('status')} pair_code={pair_code}")

        # 5. Wire adb reverse for ephemeral HTTPS port
        run_adb(args.adb, args.serial, ["reverse", "--remove-all"], check=False)
        run_adb(args.adb, args.serial, ["reverse", f"tcp:{actual_port}", f"tcp:{actual_port}"])
        reverse_wired = True
        print(f"Wired adb reverse tcp:{actual_port} -> tcp:{actual_port}")

        # 6. Cold-launch AetherLink on S22 Ultra with pinned TLS + pairing code + auto_stream
        run_adb(args.adb, args.serial, ["shell", "am", "force-stop", DEFAULT_PACKAGE], check=False)
        run_adb(args.adb, args.serial, ["shell", "setprop", "log.tag.AetherLinkAudio", "DEBUG"], check=False)
        run_adb(args.adb, args.serial, ["shell", "setprop", "log.tag.AetherLinkStream", "INFO"], check=False)
        run_adb(args.adb, args.serial, ["logcat", "-c"], check=False)

        launch_out = run_adb(
            args.adb,
            args.serial,
            [
                "shell",
                "am",
                "start",
                "-W",
                "-n",
                DEFAULT_ACTIVITY,
                "--es",
                "host",
                base_url,
                "--es",
                "pair_code",
                pair_code,
                "--es",
                "cert_pin",
                cert_pin,
                "--ez",
                "auto_stream",
                "true",
            ],
        ).stdout.strip()
        print("Launched AetherLink on S22 Ultra:\n" + launch_out)

        # 7. Observe live streaming & wait for decoded video + audio logs
        t_start = time.monotonic()
        screenshot_taken = False
        screenshot_path = Path(args.screenshot)
        screenshot_path.parent.mkdir(parents=True, exist_ok=True)
        parsed_logs: dict[str, Any] = {"video_samples": [], "audio_samples": [], "fatal_lines": []}

        while time.monotonic() - t_start < max(args.stream_secs, 10):
            time.sleep(2.0)
            elapsed = time.monotonic() - t_start
            raw_log = run_adb(
                args.adb,
                args.serial,
                ["logcat", "-d", "-s", "AetherLinkStream:V", "AetherLinkAudio:V", "AndroidRuntime:E"],
                check=False,
            ).stdout
            parsed_logs = parse_stream_logcat(raw_log)
            snap = state.snapshot()
            v_bytes = sum(v["bytes_sent"] for v in snap["video_streams"])
            a_frames = sum(a["aeth_frames_sent"] for a in snap["audio_streams"])
            print(
                f"  [t={elapsed:4.1f}s] video_log_samples={len(parsed_logs['video_samples'])} "
                f"audio_log_samples={len(parsed_logs['audio_samples'])} "
                f"srv_video_bytes={v_bytes} srv_audio_frames={a_frames}"
            )
            # Capture screenshot once hardware decoder is LIVE and top bar has settled (~6s+)
            if not screenshot_taken and len(parsed_logs["video_samples"]) >= 2 and elapsed >= 6.0:
                png_res = subprocess.run(
                    [args.adb, "-s", args.serial, "exec-out", "screencap", "-p"],
                    check=True,
                    capture_output=True,
                    timeout=15.0,
                )
                screenshot_path.write_bytes(png_res.stdout)
                screenshot_taken = True
                print(f"Captured live decoded screenshot -> {screenshot_path} ({len(png_res.stdout)} bytes)")

        if not screenshot_taken:
            png_res = subprocess.run(
                [args.adb, "-s", args.serial, "exec-out", "screencap", "-p"],
                check=True,
                capture_output=True,
                timeout=15.0,
            )
            screenshot_path.write_bytes(png_res.stdout)
            screenshot_taken = True
            print(f"Captured end-of-window screenshot -> {screenshot_path} ({len(png_res.stdout)} bytes)")

        # 8. Exercise remote touch, swipe, and key input events FROM S22 Ultra back to PC server!
        print("Exercising remote touch, swipe, and key input from S22 Ultra -> PC HTTPS server...")
        ui_nodes = dump_ui_bounds(args.adb, args.serial, ["VIEW", "MENU", "A", "L1"])
        print(f"  Located overlay nodes via uiautomator: {ui_nodes}")

        # Landscape physical screen on S22 Ultra is 3088x1440 (center ~1544, 720)
        run_adb(args.adb, args.serial, ["shell", "input", "tap", "1544", "720"], check=False)
        time.sleep(0.5)
        run_adb(args.adb, args.serial, ["shell", "input", "tap", "1240", "580"], check=False)
        time.sleep(0.5)
        run_adb(args.adb, args.serial, ["shell", "input", "swipe", "1100", "720", "1950", "720", "180"], check=False)
        time.sleep(0.6)

        if "VIEW" in ui_nodes:
            vx, vy = ui_nodes["VIEW"]
            run_adb(args.adb, args.serial, ["shell", "input", "tap", str(vx), str(vy)], check=False)
            time.sleep(0.5)
        if "MENU" in ui_nodes:
            mx, my = ui_nodes["MENU"]
            run_adb(args.adb, args.serial, ["shell", "input", "tap", str(mx), str(my)], check=False)
            time.sleep(0.5)
        if "A" in ui_nodes:
            ax, ay = ui_nodes["A"]
            run_adb(args.adb, args.serial, ["shell", "input", "tap", str(ax), str(ay)], check=False)
            time.sleep(0.5)

        # Wait briefly for FIFO input queue to flush all POSTs back to PC server
        time.sleep(1.5)

        # Collect final logcat snapshot
        final_log = run_adb(
            args.adb,
            args.serial,
            ["logcat", "-d", "-s", "AetherLinkStream:V", "AetherLinkAudio:V", "AndroidRuntime:E", "MediaCodec:I", "CCodec:I"],
            check=False,
        ).stdout
        parsed_logs = parse_stream_logcat(final_log)

        # Capture full server state before tearing down app & streams
        pre_teardown_snap = state.snapshot()

        # Gracefully exit app to trigger onDispose release-inputs & clean stream EOF
        run_adb(args.adb, args.serial, ["shell", "am", "force-stop", DEFAULT_PACKAGE], check=False)
        time.sleep(1.0)
        state.terminate_all_streams()
        time.sleep(0.5)
        post_teardown_snap = state.snapshot()

        # Compute summary statistics
        v_samples = parsed_logs["video_samples"]
        a_samples = parsed_logs["audio_samples"]
        fps_values = [s["fps"] for s in v_samples]
        decode_ms_values = [s["decode_ms"] for s in v_samples]
        kbps_values = [s["kbps"] for s in v_samples]
        # Total frames decoded: prefer exact reported decoded_frames counter if logged, else sum of 1s windows
        reported_decoded = [s["decoded_frames"] for s in v_samples if s.get("decoded_frames") is not None]
        observed_window_decoded_frames = max(reported_decoded) if reported_decoded else sum(fps_values)
        decoder_name = v_samples[-1]["decoder"] if v_samples else "none"
        is_hw_decoder = bool(
            decoder_name
            and decoder_name != "none"
            and not decoder_name.startswith("c2.android.")
            and not decoder_name.startswith("OMX.google.")
        )

        touch_events = [e for e in pre_teardown_snap["input_events"] if e["endpoint"] == "touch"]
        swipe_events = [e for e in pre_teardown_snap["input_events"] if e["endpoint"] == "swipe"]
        key_events = [e for e in pre_teardown_snap["input_events"] if e["endpoint"] == "key"]

        report = {
            "measurement_scope": LABEL,
            "timestamp_utc": utc_now_iso(),
            "device": {
                "serial": args.serial,
                "model": phone_model,
                "android_version": phone_android,
                "wm_size": wm_size,
            },
            "tls": {
                "key_type": "ECDSA P-256 (prime256v1)",
                "sha256_pin": cert_pin,
                "port": actual_port,
                "pair_complete_hits": pre_teardown_snap["pair_complete_hits"],
                "unique_nonces_seen": pre_teardown_snap["unique_nonces_seen"],
                "auth_failures": pre_teardown_snap["auth_failures"],
            },
            "video_decode": {
                "measurement_scope": LABEL,
                "decoder_name": decoder_name,
                "hardware_accelerated": is_hw_decoder,
                "resolution": f"{v_samples[-1]['width']}x{v_samples[-1]['height']}" if v_samples else "unknown",
                "log_sample_count": len(v_samples),
                "decoded_frames_total": observed_window_decoded_frames,
                "fps_samples": fps_values,
                "fps_avg": round(statistics.mean(fps_values), 2) if fps_values else 0.0,
                "fps_min": min(fps_values) if fps_values else 0,
                "fps_max": max(fps_values) if fps_values else 0,
                "decode_ms_avg": round(statistics.mean(decode_ms_values), 2) if decode_ms_values else 0.0,
                "decode_ms_max": max(decode_ms_values) if decode_ms_values else 0,
                "connect_ms": v_samples[0]["connect_ms"] if v_samples else 0,
                "first_frame_ms": v_samples[0]["first_frame_ms"] if v_samples else 0,
                "kbps_avg": round(statistics.mean(kbps_values), 1) if kbps_values else 0.0,
                "drops_final": v_samples[-1]["drops"] if v_samples else 0,
                "recoveries_final": v_samples[-1]["recoveries"] if v_samples else 0,
                "jpeg_fallback_hits": pre_teardown_snap["jpeg_fallback_hits"],
                "server_streams": pre_teardown_snap["video_streams"],
            },
            "audio_stream": {
                "measurement_scope": LABEL,
                "log_sample_count": len(a_samples),
                "samples": a_samples,
                "buf_ms_avg": round(statistics.mean(s["buf_ms"] for s in a_samples), 1) if a_samples else None,
                "av_offset_ms_avg": round(statistics.mean(s["av_offset_ms"] for s in a_samples), 1) if a_samples else None,
                "plc_final": a_samples[-1]["plc"] if a_samples else None,
                "drops_final": a_samples[-1]["drops"] if a_samples else None,
                "server_streams": pre_teardown_snap["audio_streams"],
            },
            "input_round_trip": {
                "measurement_scope": LABEL,
                "total_events": len(pre_teardown_snap["input_events"]),
                "touch_count": len(touch_events),
                "swipe_count": len(swipe_events),
                "key_count": len(key_events),
                "events": pre_teardown_snap["input_events"],
            },
            "screenshot": {
                "path": str(screenshot_path),
                "exists": screenshot_path.is_file(),
                "bytes": screenshot_path.stat().st_size if screenshot_path.is_file() else 0,
            },
            "hygiene": {
                "fatal_log_lines": parsed_logs["fatal_lines"],
                "residual_active_ffmpeg": post_teardown_snap["residual_active_ffmpeg"],
            },
        }

        video_pass = (
            len(v_samples) >= 1
            and observed_window_decoded_frames > 0
            and is_hw_decoder
            and pre_teardown_snap["jpeg_fallback_hits"] == 0
        )
        audio_server_frames = sum(a["aeth_frames_sent"] for a in pre_teardown_snap["audio_streams"])
        audio_pass = audio_server_frames >= 50 and len(a_samples) >= 1
        input_pass = len(touch_events) >= 1 and len(key_events) >= 1
        screenshot_pass = report["screenshot"]["exists"] and report["screenshot"]["bytes"] > 10_000
        no_fatal = len(parsed_logs["fatal_lines"]) == 0
        all_pass = video_pass and audio_pass and input_pass and screenshot_pass and no_fatal

        report["verdict"] = {
            "measurement_scope": LABEL,
            "all_pass": all_pass,
            "video_hw_decode_pass": video_pass,
            "audio_rx_playout_pass": audio_pass,
            "input_round_trip_pass": input_pass,
            "screenshot_pass": screenshot_pass,
            "no_fatal_crashes": no_fatal,
        }

        if args.out_json:
            out_p = Path(args.out_json)
            out_p.parent.mkdir(parents=True, exist_ok=True)
            out_p.write_text(json.dumps(report, indent=2), encoding="utf-8")

        print(f"\n=== SUMMARY ({LABEL}) ===")
        print(json.dumps(report, indent=2))
        return 0 if all_pass else 1

    finally:
        print("\nCleaning up synthetic server, ffmpeg children, and adb reverse...")
        state.terminate_all_streams()
        if server is not None:
            try:
                server.shutdown()
                server.server_close()
            except Exception:  # noqa: BLE001
                pass
        if server_thread is not None:
            server_thread.join(timeout=3.0)
        if reverse_wired:
            run_adb(args.adb, args.serial, ["reverse", "--remove-all"], check=False)
        tmp_dir_obj.cleanup()
        print("Cleanup complete.")


if __name__ == "__main__":
    raise SystemExit(main())
