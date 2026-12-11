#!/usr/bin/env python3
"""Exercise an installed OpenCode on a controlling PTY during managed tunnel loss.

Run after cargo build --locked. Uses a local TCP forwarder, isolated OpenCode
settings, and a mock model. No SSH host, API credentials, or VS Code required.
"""
import errno
import fcntl
import http.server
import json
import os
from pathlib import Path
import pty
import re
import select
import shlex
import signal
import socket
import socketserver
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

from smoke_open_agents import ANSWER, Mock, TOKEN


def forward(port, upstream, root):
    with (root / "attempts").open("a") as log:
        print(os.getpid(), file=log)
    if (root / "ready-pid").exists():
        # SSH can explicitly open /dev/tty. A retry cannot prompt on, or
        # change job control for, the agent's controlling terminal.
        try:
            fd = os.open("/dev/tty", os.O_RDWR)
        except OSError as exc:
            if exc.errno not in (errno.ENXIO, errno.ENODEV, errno.ENOENT):
                raise
        else:
            os.close(fd)
            raise AssertionError("reconnect inherited the agent terminal")
    if (root / "offline").exists():
        return 255

    class Relay(socketserver.BaseRequestHandler):
        def handle(self):
            with socket.create_connection(("127.0.0.1", upstream)) as remote:
                peers = {remote: self.request, self.request: remote}
                while True:
                    for source in select.select(list(peers), [], [])[0]:
                        data = source.recv(65536)
                        if not data:
                            return
                        peers[source].sendall(data)

    class Server(socketserver.ThreadingTCPServer):
        allow_reuse_address = True
        daemon_threads = True

    with Server(("127.0.0.1", port), Relay) as server:
        (root / "ready-pid").write_text(str(os.getpid()))
        server.serve_forever()


class Model(Mock):
    def do_GET(self):
        if self.path != "/v1/models" or self.headers.get("Authorization") != f"Bearer {TOKEN}":
            self.send_error(403)
            return
        payload = json.dumps({"data": [{"id": "org/shared"}]}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def terminal_session():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def exercise(root, model_port, specified_only):
    project = root / "project"
    project.mkdir()
    with socket.socket() as reserved:
        reserved.bind(("127.0.0.1", 0))
        port = reserved.getsockname()[1]

    command = shlex.join([sys.executable, str(Path(__file__).resolve()), "forward",
                          str(port), str(model_port), str(root)])
    backend = {"protocol": "chat_completions", "url": f"http://127.0.0.1:{port}/v1",
               "model": "org/shared", "auth": {"type": "bearer", "token": TOKEN},
               "access": {"command": "exec " + command, "persistent": True, "timeout_secs": 2,
                          "health_check_interval_secs": 1}}
    settings = {"agents": {"opencode": {"backend": "gpu"}}, "backends": {"gpu": backend},
                "model_catalog_refresh_interval_secs": 1}
    config = root / "config.json"
    config.write_text(json.dumps(settings))
    env = {k: os.environ[k] for k in ("PATH", "LANG", "TMPDIR") if k in os.environ}
    for key in ("XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_CONFIG_HOME", "OPENCODE_CONFIG_DIR"):
        env[key] = str(root / key.lower())
    env.update(TERM="xterm-256color", TERM_PROGRAM="vscode", OPENCODE_DISABLE_AUTOUPDATE="true",
               OPENCODE_DISABLE_MODELS_FETCH="true", HTTP_PROXY="http://127.0.0.1:1",
               HTTPS_PROXY="http://127.0.0.1:1", NO_PROXY="127.0.0.1,localhost")
    launcher = Path("target/debug/wmlm").resolve()
    args = [str(launcher), "opencode", "--config", str(config)]
    if specified_only:
        args.append("--specified-only")
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 44, 140, 0, 0))
    proc = subprocess.Popen(args, stdin=slave, stdout=slave, stderr=slave, cwd=project,
                            env=env, preexec_fn=terminal_session)
    os.close(slave)
    output = bytearray()

    def until(check, label, seconds=18):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                raise AssertionError(f"launcher exited {proc.returncode} during {label}")
            if check():
                return
            if select.select([master], [], [], .1)[0]:
                try:
                    output.extend(os.read(master, 65536))
                except OSError as exc:
                    if exc.errno != errno.EIO:
                        raise
        screen = re.sub(rb'\x1b\[[0-?]*[ -/]*[@-~]', b'', output)
        raise AssertionError(f"timeout during {label}: {screen[-1500:]!r}")

    def submit(text):
        os.write(master, text.encode())
        time.sleep(.35)
        os.write(master, b"\r")

    try:
        until(lambda: b'Ask anything' in output and b'org/shared' in output, "OpenCode interactive startup")
        foreground = os.tcgetpgrp(master)
        assert foreground > 0 and foreground != proc.pid
        submit("Reply to the first turn")
        until(lambda: ANSWER.encode() in output and b'state=idle' in output.split(b'state=working')[-1],
              "first response")
        sessions = re.findall(rb'state=working:id=(ses_[a-zA-Z0-9]+)', output)
        assert sessions, "missing OpenCode conversation ID"
        output.clear()
        (root / "offline").touch()
        pid = int((root / "ready-pid").read_text())
        os.kill(pid, signal.SIGKILL)
        until(lambda: len((root / "attempts").read_text().splitlines()) >= 3,
              "two failed reconnects while agent owns the terminal")
        assert os.tcgetpgrp(master) == foreground
        submit("/models")
        until(lambda: b"Select model" in output, "model picker during outage")
        os.write(master, b"\x1b")
        (root / "offline").unlink()
        until(lambda: int((root / "ready-pid").read_text() or 0) not in (0, pid), "tunnel recovery")
        time.sleep(1)
        output.clear()
        submit("Reply to the second turn")
        until(lambda: sessions[-1] in output and ANSWER.encode() in output and
              b'state=idle' in output.split(b'state=working')[-1], "second response in original session")
        assert os.tcgetpgrp(master) == foreground
    finally:
        if proc.poll() is None:
            proc.terminate()
            # Interactive agents restore their screen on exit. Keep consuming the
            # terminal like an emulator would, including during shutdown.
            try:
                until_exit = time.monotonic() + 15
                while proc.poll() is None and time.monotonic() < until_exit:
                    if select.select([master], [], [], .1)[0]:
                        try:
                            os.read(master, 65536)
                        except OSError as exc:
                            if exc.errno != errno.EIO:
                                raise
                proc.wait(timeout=1)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
        os.close(master)
    print(f"PASS OpenCode {'--specified-only' if specified_only else 'default'}: "
          "same foreground process and conversation after tunnel death and failed reconnects", flush=True)


if __name__ == "__main__":
    if sys.argv[1:2] == ["forward"]:
        sys.exit(forward(int(sys.argv[2]), int(sys.argv[3]), Path(sys.argv[4])))
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model) as backend:
        backend.captured, backend.test_tools, backend.fixture = [], False, Path("unused")
        threading.Thread(target=backend.serve_forever, daemon=True).start()
        for specified_only in (False, True):
            with tempfile.TemporaryDirectory(prefix="wmlm-tunnel-") as directory:
                exercise(Path(directory), backend.server_port, specified_only)
        backend.shutdown()
