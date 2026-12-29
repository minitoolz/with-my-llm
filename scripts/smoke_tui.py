#!/usr/bin/env python3
"""Exercise terminal configuration against a disposable credential file."""
import errno
import json
import os
from pathlib import Path
import pty
import select
import subprocess
import sys
import tempfile
import time
import tty


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/wmlm").resolve()
    with tempfile.TemporaryDirectory(prefix="wmlm-tui-") as directory:
        config = Path(directory) / "settings" / "credential.json"
        master, slave = pty.openpty()
        tty.setraw(slave)
        child = subprocess.Popen([str(binary), "cfg", "--config", str(config)],
                                 stdin=slave, stdout=slave, stderr=slave)
        os.close(slave)
        buffer = b""

        def expect(text):
            nonlocal buffer
            deadline = time.monotonic() + 10
            needle = text.encode()
            while needle not in buffer:
                if time.monotonic() > deadline:
                    raise AssertionError(f"Expected {text!r}; received {buffer!r}")
                if select.select([master], [], [], 0.2)[0]:
                    try:
                        block = os.read(master, 65536)
                    except OSError as exc:
                        if exc.errno == errno.EIO:
                            block = b""
                        else:
                            raise
                    if not block:
                        raise AssertionError(f"TUI exited while waiting for {text!r}: {buffer!r}")
                    buffer += block
            buffer = buffer.split(needle, 1)[1]

        def send(data=b"\r"):
            os.write(master, data)
            time.sleep(0.05)

        try:
            expect("Add backend")
            send(b"\x1b[B" * 5 + b"\r")
            expect("Random port candidates (ports, ranges, comma-separated)")
            expect("1024-65535")
            # Replace the initial text, reject an invalid range, then save a union.
            send(b"\x7f" * len("1024-65535") + b"9000-8000\r")
            expect("Port range start must not exceed its end")
            send(b"\x7f" * len("1024-65535") + b"8000 - 8100,9000\r")
            expect("Saved to")
            expect("Add backend")
            send()
            expect("Backend name")
            send(b"smoke\r")
            expect("Use {PORT}")
            expect("Backend base URL")
            expect("http://127.0.0.1:8000/v1")
            send(b"\x7f" * len("http://127.0.0.1:8000/v1") + b"http://127.0.0.1:{PoRt}/v1\r")
            expect("Backend API protocol")
            send()
            expect("Default model")
            send()
            expect("Authentication")
            send(b"\x1b[B\r")
            expect("Bearer token")
            # Empty new credentials must keep the prompt open.
            send()
            expect("Bearer token")
            send(b"secret-key")
            expect("*******key")
            send(b"\x7f")
            expect("******-ke")
            send(b"y\r")
            expect("Backend access")
            send()
            expect("Do you want to test the connection?")
            # This configuration smoke test does not run a backend server.
            send(b"n")
            expect("Saved to")
            expect("Add backend")
            send(b"\x1b[B" * 3 + b"\r")
            expect("Agent")
            send()
            expect("Backend")
            send()
            expect("Model override")
            send()
            expect("Saved to")
            # A rename updates the binding. Enter on the next edit keeps the name.
            for previous, replacement in [("smoke", b"renamed"), ("renamed", b"")]:
                expect("Add backend")
                send(b"\x1b[B\r")
                expect("Backend")
                send()
                expect("Backend name")
                expect(previous)
                send(replacement + b"\r")
                for prompt in ("Backend base URL", "Backend API protocol", "Default model",
                               "Keep existing authentication credentials?", "Backend access"):
                    expect(prompt)
                    send()
                expect("Do you want to test the connection?")
                send(b"n")
                expect("Saved to")
                saved = json.loads(config.read_text())
                assert list(saved["backends"]) == ["renamed"]
                assert saved["agents"]["pi"]["backend"] == "renamed"
            expect("Add backend")
            send(b"\x1b[B" * 4 + b"\r")
            expect("Web search provider")
            send(b"\x1b[B" * 2 + b"\r")
            expect("Brave API key")
            send(b"brave-secret")
            expect("*********ret")
            send()
            expect("Saved to")
            expect("Add backend")
            send(b"\x1b[B" * 4 + b"\r")
            expect("Web search provider")
            send()
            expect("Brave API key (empty: keep existing)")
            send()
            expect("Saved to")
            expect("Add backend")
            send(b"\x1b[B" * 7 + b"\r")
            expect("Model probe soft timeout")
            send(b"3\r")
            expect("Model probe hard timeout")
            send(b"9\r")
            expect("Catalog refresh interval")
            send(b"120\r")
            expect("Saved to")
            expect("Add backend")
            # Exit is the final item. Wrap upward from the default first item
            # so adding another menu action cannot silently select the wrong one.
            send(b"\x1b[A")
            expect("❯ Exit")
            send()
            deadline = time.monotonic() + 5
            while child.poll() is None:
                assert time.monotonic() < deadline, f"TUI did not exit: {buffer!r}"
                if select.select([master], [], [], 0.1)[0]:
                    try:
                        buffer += os.read(master, 65536)
                    except OSError as exc:
                        if exc.errno != errno.EIO:
                            raise
            assert child.returncode == 0
            data = json.loads(config.read_text())
            assert data["model_probe_soft_timeout_secs"] == 3
            assert data["model_probe_hard_timeout_secs"] == 9
            assert data["model_catalog_refresh_interval_secs"] == 120
            assert data["random_port_candidates"] == "8000 - 8100,9000"
            assert data["agents"]["pi"]["backend"] == "renamed"
            assert data["backends"]["renamed"]["model"] is None
            assert data["backends"]["renamed"]["url"] == "http://127.0.0.1:{PoRt}/v1"
            assert data["backends"]["renamed"]["auth"]["token"] == "secret-key"
            assert data["web_search"]["api_key"] == "brave-secret"
            assert config.stat().st_mode & 0o777 == 0o600
            assert config.parent.stat().st_mode & 0o777 == 0o700
            print("PASS TUI: random port candidates, add backend, masked API keys, backspace, keep existing key, "
                  "blank model, bind Pi, rename backend, save 0600 credentials, exit")
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
            os.close(master)


if __name__ == "__main__":
    main()
