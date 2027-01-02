#!/usr/bin/env python3
"""Clean-install smoke check for packaged xlr release archives.

Extracts an archive into a temporary directory whose path contains spaces and
lives outside the repository checkout, runs the extracted binary from a decoy
workspace with fresh HOME/USERPROFILE/XLR_HOME values, and verifies:

- archive contents (binary, LICENSE, README.md, CHANGELOG.md)
- --version and --help
- the decoy workspace .env is never loaded without --config
- one -p --json turn against a loopback fake Chat Completions SSE server
  produces valid NDJSON, a successful result, and the expected request.

Only the Python 3 standard library is used.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile
import threading
import zipfile
from pathlib import Path

SMOKE_API_KEY = "smoke-test-key-local-only"
SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$")

SSE_RESPONSE = (
    b"HTTP/1.1 200 OK\r\n"
    b"Content-Type: text/event-stream; charset=utf-8\r\n"
    b"Connection: close\r\n"
    b"\r\n"
    b'data: {"choices":[{"index":0,"delta":{"content":"pong"}}]}\n\n'
    b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\n'
    b'data: {"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":1,"total_tokens":6}}\n\n'
    b"data: [DONE]\n\n"
)


class SmokeError(RuntimeError):
    pass


def check(condition, message):
    if not condition:
        raise SmokeError(message)


def run_command(args, cwd, env, timeout=60):
    return subprocess.run(
        [str(arg) for arg in args],
        cwd=str(cwd),
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )


class FakeProvider:
    """Tiny loopback Chat Completions SSE server on 127.0.0.1."""

    def __init__(self):
        self._stop = threading.Event()
        self._requests = []
        self._lock = threading.Lock()
        self._error = None
        self._sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._sock.bind(("127.0.0.1", 0))
        self._sock.listen(8)
        self._sock.settimeout(0.2)
        self.port = self._sock.getsockname()[1]
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def start(self):
        self._thread.start()

    def stop(self):
        self._stop.set()
        try:
            self._sock.close()
        except OSError:
            pass
        self._thread.join(timeout=3)

    def requests(self):
        with self._lock:
            return list(self._requests)

    def error(self):
        with self._lock:
            return self._error

    def _serve(self):
        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            try:
                with conn:
                    conn.settimeout(5)
                    self._handle(conn)
            except Exception as exc:  # report from the main thread
                if not self._stop.is_set():
                    with self._lock:
                        self._error = exc

    def _handle(self, conn):
        buffer = bytearray()
        while b"\r\n\r\n" not in buffer:
            chunk = conn.recv(4096)
            if not chunk:
                return
            buffer.extend(chunk)
            if len(buffer) > 2 * 1024 * 1024:
                raise SmokeError("provider request headers are too large")
        head, _, rest = bytes(buffer).partition(b"\r\n\r\n")
        lines = head.decode("iso-8859-1", "replace").split("\r\n")
        request_line = lines[0] if lines else ""
        parts = request_line.split()
        path = parts[1] if len(parts) >= 2 else ""
        headers = {}
        for line in lines[1:]:
            if ":" in line:
                key, value = line.split(":", 1)
                headers[key.strip().lower()] = value.strip()
        try:
            content_length = int(headers.get("content-length", "0") or "0")
        except ValueError:
            content_length = 0
        body = bytearray(rest)
        while len(body) < content_length:
            chunk = conn.recv(4096)
            if not chunk:
                break
            body.extend(chunk)
        parsed = None
        if content_length > 0 and len(body) >= content_length:
            try:
                parsed = json.loads(bytes(body[:content_length]).decode("utf-8"))
            except (UnicodeDecodeError, json.JSONDecodeError):
                parsed = None
        with self._lock:
            self._requests.append({"path": path, "headers": headers, "body": parsed})
        conn.sendall(SSE_RESPONSE)


def extract_archive(archive, destination):
    destination.mkdir(parents=True, exist_ok=False)
    if archive.name.endswith(".zip"):
        with zipfile.ZipFile(archive) as handle:
            handle.extractall(destination)
    elif archive.name.endswith(".tar.gz") or archive.name.endswith(".tgz"):
        with tarfile.open(archive, "r:*") as handle:
            try:
                handle.extractall(destination, filter="data")
            except TypeError:
                handle.extractall(destination)
    else:
        raise SmokeError(f"unsupported archive format: {archive.name}")


def prepare_base_dir(target):
    runner_temp = os.environ.get("RUNNER_TEMP")
    root = Path(runner_temp) if runner_temp else Path(tempfile.gettempdir())
    base = root / "xlr install test" / target
    for checkout in (os.environ.get("GITHUB_WORKSPACE"), os.getcwd()):
        if not checkout:
            continue
        try:
            base.resolve().relative_to(Path(checkout).resolve())
        except ValueError:
            continue
        raise SmokeError(
            f"temporary install directory {base} must be outside the git checkout {checkout}"
        )
    if base.exists():
        shutil.rmtree(base)
    return base


def run_smoke(archive_arg, target, binary_name):
    archive = Path(archive_arg).resolve()
    check(archive.is_file(), f"archive not found: {archive}")
    base = prepare_base_dir(target)

    extract_dir = base / "extracted files"
    fresh_home = base / "fresh home"
    fresh_xlr_home = base / "fresh xlr home"
    workspace = base / "decoy workspace"

    extract_archive(archive, extract_dir)
    for directory in (fresh_home, fresh_xlr_home, workspace):
        directory.mkdir(parents=True, exist_ok=False)

    present = {entry.name for entry in extract_dir.iterdir()}
    required = {binary_name, "LICENSE", "README.md", "CHANGELOG.md"}
    missing = sorted(required - present)
    check(
        not missing,
        f"archive {archive.name} is missing required files {missing}; found {sorted(present)}",
    )
    binary = extract_dir / binary_name
    check(binary.is_file(), f"binary is not a regular file: {binary}")
    if os.name != "nt":
        check(os.access(binary, os.X_OK), f"binary is not executable: {binary}")

    decoy_env = workspace / ".env"
    decoy_env.write_text(
        "OPENAI_BASE_URL=http://127.0.0.1:1/decoy\n"
        f"OPENAI_API_KEY={SMOKE_API_KEY}\n"
        "MODEL=decoy-workspace-model\n"
        "API_PROTOCOL=chat-completions\n"
        "MAX_RETRIES=0\n",
        encoding="utf-8",
    )

    env = os.environ.copy()
    for key in list(env.keys()):
        if key.startswith("XLR_") or key in (
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "MODEL",
            "API_PROTOCOL",
            "CONTEXT_WINDOW",
        ):
            env.pop(key, None)
    env["HOME"] = str(fresh_home)
    env["USERPROFILE"] = str(fresh_home)
    env["XLR_HOME"] = str(fresh_xlr_home)
    env["NO_COLOR"] = "1"

    version_proc = run_command([binary, "--version"], workspace, env, timeout=30)
    check(
        version_proc.returncode == 0,
        f"--version exited {version_proc.returncode}: stdout={version_proc.stdout!r} stderr={version_proc.stderr!r}",
    )
    version = version_proc.stdout.strip()
    check(
        bool(SEMVER_RE.match(version)),
        f"--version did not print a plain semantic version: {version!r}",
    )

    help_proc = run_command([binary, "--help"], workspace, env, timeout=30)
    check(
        help_proc.returncode == 0,
        f"--help exited {help_proc.returncode}: stdout={help_proc.stdout!r} stderr={help_proc.stderr!r}",
    )
    check("usage:" in help_proc.stdout.lower(), "--help output is missing usage text")
    check(
        "--config" in help_proc.stdout and "--print" in help_proc.stdout,
        "--help output is missing expected CLI flags",
    )

    isolation_proc = run_command(
        [binary, "--no-session", "-p", "--json", "ping"],
        workspace,
        env,
        timeout=60,
    )
    isolation_output = (isolation_proc.stdout or "") + "\n" + (isolation_proc.stderr or "")
    check(
        isolation_proc.returncode != 0,
        "xlr unexpectedly succeeded without --config; the decoy workspace .env may have been loaded",
    )
    check(
        "config file not found" in isolation_output.lower(),
        "expected a config-not-found error without --config; "
        f"got exit {isolation_proc.returncode}, stdout={isolation_proc.stdout!r}, stderr={isolation_proc.stderr!r}",
    )

    server = FakeProvider()
    server.start()
    try:
        config_path = base / "provider config.env"
        config_path.write_text(
            f"OPENAI_BASE_URL=http://127.0.0.1:{server.port}/v1\n"
            f"OPENAI_API_KEY={SMOKE_API_KEY}\n"
            "MODEL=smoke-model\n"
            "API_PROTOCOL=chat-completions\n"
            "MAX_RETRIES=0\n"
            "IDLE_TIMEOUT_MS=15000\n"
            "CONNECT_TIMEOUT_MS=15000\n",
            encoding="utf-8",
        )
        turn = run_command(
            [binary, "--config", config_path, "-p", "--json", "ping"],
            workspace,
            env,
            timeout=60,
        )
    finally:
        server.stop()

    check(server.error() is None, f"fake provider server failed: {server.error()!r}")
    check(
        turn.returncode == 0,
        f"-p --json turn failed (exit {turn.returncode}): stdout={turn.stdout!r} stderr={turn.stderr!r}",
    )

    events = []
    for line_number, line in enumerate(turn.stdout.splitlines(), 1):
        if not line.strip():
            continue
        try:
            value = json.loads(line)
        except json.JSONDecodeError as exc:
            raise SmokeError(f"stdout line {line_number} is not valid JSON: {line!r} ({exc})")
        check(
            isinstance(value, dict),
            f"stdout line {line_number} is not a JSON object: {line!r}",
        )
        events.append(value)
    check(bool(events), "no NDJSON events were emitted")
    error_events = [event for event in events if event.get("type") == "error"]
    check(not error_events, f"unexpected error event(s): {error_events!r}")
    results = [event for event in events if event.get("type") == "result"]
    check(
        len(results) == 1,
        f"expected exactly one result event, got {len(results)}: {events!r}",
    )
    result = results[0]
    check(result.get("ok") is True, f"result event is not ok: {result!r}")
    check(result.get("exitCode") == 0, f"result exitCode is not 0: {result!r}")
    check(
        "pong" in str(result.get("text", "")),
        f"result text does not include pong: {result!r}",
    )
    streamed_text = "".join(
        str(event.get("delta", "")) for event in events if event.get("type") == "text"
    )
    check("pong" in streamed_text, f"streamed text does not include pong: {streamed_text!r}")

    requests = server.requests()
    check(
        len(requests) == 1,
        f"expected exactly one provider request, got {len(requests)}: {[item['path'] for item in requests]}",
    )
    request = requests[0]
    check(
        request["path"] == "/v1/chat/completions",
        f"unexpected provider request path: {request['path']!r}",
    )
    body = request.get("body")
    check(isinstance(body, dict), f"provider request body was not JSON: {body!r}")
    check(
        body.get("model") == "smoke-model",
        f"provider request model was {body.get('model')!r}; decoy workspace .env isolation failed",
    )
    check(body.get("stream") is True, "provider request did not request streaming")
    messages = body.get("messages")
    check(
        isinstance(messages, list)
        and any(
            isinstance(message, dict)
            and message.get("role") == "user"
            and "ping" in str(message.get("content", ""))
            for message in messages
        ),
        f"provider request did not carry the user prompt: {messages!r}",
    )

    print(
        f"smoke: OK target={target} version={version} archive={archive.name} requests={len(requests)}"
    )


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Clean-install smoke check for packaged xlr archives"
    )
    parser.add_argument("--archive", required=True, help="path to .tar.gz or .zip archive")
    parser.add_argument("--target", required=True, help="target triple label of the archive")
    parser.add_argument(
        "--binary-name",
        default=None,
        help="binary filename inside the archive (default: xlr, or xlr.exe for windows targets)",
    )
    args = parser.parse_args(argv)
    if not re.fullmatch(r"[A-Za-z0-9._-]+", args.target):
        parser.error("--target must contain only letters, digits, '.', '_' or '-'")
    binary_name = args.binary_name or (
        "xlr.exe" if "windows" in args.target else "xlr"
    )
    if not re.fullmatch(r"[A-Za-z0-9._-]+", binary_name):
        parser.error("--binary-name must be a simple filename")
    try:
        run_smoke(args.archive, args.target, binary_name)
    except SmokeError as exc:
        print(f"smoke: FAIL: {exc}", file=sys.stderr)
        return 1
    except subprocess.TimeoutExpired as exc:
        print(f"smoke: FAIL: command timed out: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
