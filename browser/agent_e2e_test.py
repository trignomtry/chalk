#!/usr/bin/env python3
"""End-to-end test of Chalk's browser sub-agent with a local car dealership.

This is the slow, model-in-the-loop test. It starts a demo dealership, an isolated
Chalk server, signs up, asks Chalk to find the 2019 Honda Civic, and verifies the
browser sub-agent reports the exact mileage, price and VIN.

Requirements:
  * a built Chalk binary (target/debug/chalk or target/release/chalk);
  * Python Playwright + Chromium (see browser/README.md);
  * a reachable model, by default Ollama with qwen3.5:2b.

Run:
    python3 browser/agent_e2e_test.py
    python3 browser/agent_e2e_test.py --chalk target/release/chalk --model gemma4:e2b
"""

from __future__ import annotations

import argparse
import http.cookiejar
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(ROOT)
sys.path.insert(0, ROOT)

import demo_site  # noqa: E402


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_http(url: str, timeout: float = 60) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=2) as response:
                if response.status < 500:
                    return True
        except Exception:
            time.sleep(0.2)
    return False


class Client:
    def __init__(self, base: str):
        self.base = base
        self.jar = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.jar))

    def call(self, path: str, body: dict | None = None, timeout: float = 60) -> dict:
        request = urllib.request.Request(
            self.base + path,
            data=json.dumps(body).encode() if body is not None else None,
            headers={"Content-Type": "application/json"},
        )
        with self.opener.open(request, timeout=timeout) as response:
            return json.loads(response.read().decode())

    def stream(self, turn_id: str, timeout: float = 900):
        request = urllib.request.Request(self.base + f"/api/chat/turn/{turn_id}?offset=0")
        with self.opener.open(request, timeout=timeout) as response:
            for line in response:
                line = line.decode().strip()
                if line:
                    try:
                        yield json.loads(line)
                    except json.JSONDecodeError:
                        pass


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--chalk", default=os.path.join(REPO, "target/debug/chalk"))
    parser.add_argument("--model", default=os.environ.get("MODEL", "qwen3.5:2b"))
    parser.add_argument("--provider", default=os.environ.get("MODEL_PROVIDER", "ollama"))
    parser.add_argument("--timeout", type=int, default=600)
    args = parser.parse_args()

    binary = os.path.abspath(args.chalk)
    if not os.path.exists(binary):
        print(f"Chalk binary not found at {binary}; run `cargo build` first.", file=sys.stderr)
        return 2

    site, site_port = demo_site.serve(0)
    data_dir = tempfile.mkdtemp(prefix="chalk-agent-e2e-")
    chalk_port = free_port()
    bridge_port = free_port()
    base = f"http://127.0.0.1:{chalk_port}"
    env = dict(os.environ)
    env.update({
        "PORT": str(chalk_port),
        "BIND": "127.0.0.1",
        "CHALK_DATA": os.path.join(data_dir, "chalk.json"),
        "CHALK_LEARNERS": os.path.join(data_dir, "learners"),
        "CHALK_BROWSERS": os.path.join(data_dir, "browsers"),
        "CHALK_BROWSER_PORT": str(bridge_port),
        "CHALK_BROWSER_ALLOW_LOCAL": "1",
        "MODEL_PROVIDER": args.provider,
        "MODEL": args.model,
    })
    log_path = os.path.join(data_dir, "chalk.log")
    log_file = open(log_path, "w")
    server = subprocess.Popen(
        [binary],
        cwd=REPO,
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    user = f"be2e{int(time.time()) % 100000000}"
    try:
        if not wait_http(base + "/api/status", 120):
            print("Chalk did not start. Log:", file=sys.stderr)
            print(open(log_path).read()[-4000:], file=sys.stderr)
            return 1
        client = Client(base)
        client.call("/api/signup", {"username": user, "password": "password123"})
        prompt = (
            f"Use start_browser_agent with start_url http://127.0.0.1:{site_port} "
            "to find the 2019 Honda Civic listing. The browser agent must report the exact "
            "mileage, price and VIN. Then use check_browser_agent with wait_seconds 60 to get its report."
        )
        turn = client.call("/api/chat", {"message": prompt})["turnId"]
        print(f"chat turn: {turn}")

        task = None
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            state = client.call("/api/browser/state?page=0")
            tasks = state.get("tasks") or []
            if task is None:
                task = next((t for t in tasks if t.get("source") == "chat"), None)
                if task:
                    print(f"browser task: {task['id']}")
            if task:
                current = next((t for t in tasks if t["id"] == task["id"]), None)
                if current is None:
                    history = state.get("history") or []
                    current = next((t for t in history if t["id"] == task["id"]), None)
                if current and current.get("status") in ("done", "failed", "cancelled"):
                    report = current.get("report") or ""
                    print(f"browser status: {current['status']}")
                    print("report:", report[:1200])
                    if current.get("status") != "done":
                        print("error:", current.get("error"), file=sys.stderr)
                        return 1
                    for expected in ("48,210 miles", "$16,450", "2HGFC2F69KH512908"):
                        if expected not in report:
                            print(f"report is missing {expected!r}", file=sys.stderr)
                            return 1
                    print("browser sub-agent facts: PASS")
                    break
            time.sleep(3)
        else:
            print("timed out waiting for the browser task", file=sys.stderr)
            return 1

        # The main chat should either report the facts in its own turn or via a proactive
        # completion note. Allow the chat turn to finish first.
        chat_deadline = time.time() + min(args.timeout, 600)
        chat_ok = False
        while time.time() < chat_deadline:
            thread = client.call("/api/thread?limit=12")
            texts = [m.get("content", "") for m in thread.get("messages", []) if m.get("role") == "assistant"]
            if any("48,210 miles" in text or "48210" in text for text in texts):
                chat_ok = True
                break
            time.sleep(4)
        print("main chat reported the facts:", "PASS" if chat_ok else "not seen yet")
        if not chat_ok:
            print("(The browser report is authoritative; the main turn may still be running.)")
        return 0
    except Exception as exc:
        print(f"FAIL: {exc}", file=sys.stderr)
        try:
            print(open(log_path).read()[-4000:], file=sys.stderr)
        except Exception:
            pass
        return 1
    finally:
        try:
            server.send_signal(signal.SIGTERM)
            server.wait(timeout=8)
        except Exception:
            server.kill()
        # The server normally stops its bridge in Drop; SIGTERM does not run Drop, so use
        # the PID file the bridge writes on start.
        pid_file = os.path.join(data_dir, "browsers", ".bridge.pid")
        try:
            pid = int(open(pid_file).read().strip())
            os.kill(pid, signal.SIGTERM)
        except Exception:
            pass
        site.shutdown()
        log_file.close()
        shutil.rmtree(data_dir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
