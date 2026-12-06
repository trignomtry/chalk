#!/usr/bin/env python3
"""End-to-end smoke test for Chalk's Playwright bridge.

Runs a local car dealership, starts the bridge exactly the way the Rust server
does (headless, isolated profile directory, bearer token), and exercises:

  * searching inventory and reading a car's mileage, price and VIN;
  * per-user cookie/localStorage isolation and persistence across reconnects;
  * prompt-injection detection warnings;
  * blocking of payments/logins (and password fields) for the agent;
  * human takeover and agent action refusal;
  * private-address and file:// URL blocking.

Run:  python3 browser/smoke_test.py
Exit code 0 means every check passed.
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, ROOT)

import demo_site  # noqa: E402
from bridge import BridgeError, UrlGuard  # noqa: E402


TOKEN = "smoke-test-token-" + os.urandom(6).hex()
PASSED = 0
FAILED = 0


def check(condition, label, detail=""):
    global PASSED, FAILED
    if condition:
        PASSED += 1
        print(f"  ok  {label}")
    else:
        FAILED += 1
        print(f" FAIL {label}" + (f" — {detail}" if detail else ""))


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


class BridgeClient:
    def __init__(self, base: str, token: str):
        self.base = base.rstrip("/")
        self.token = token
        self.user = ""

    def call(self, method: str, path: str, body: dict | None = None, user: str = "") -> tuple[int, dict]:
        if user:
            self.user = user
        data = None
        if method == "POST":
            payload = dict(body or {})
            if self.user:
                payload.setdefault("user", self.user)
            data = json.dumps(payload).encode()
        elif self.user:
            sep = "&" if "?" in path else "?"
            path = f"{path}{sep}user={self.user}"
        req = urllib.request.Request(
            self.base + path,
            data=data,
            method=method,
            headers={"Authorization": f"Bearer {self.token}", "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(req, timeout=120) as res:
                return res.status, json.loads(res.read().decode())
        except urllib.error.HTTPError as exc:
            return exc.code, json.loads(exc.read().decode())

    def ok(self, method: str, path: str, body: dict | None = None, user: str = "") -> dict:
        status, data = self.call(method, path, body, user)
        if status != 200 or not data.get("ok"):
            raise AssertionError(f"{method} {path} -> {status}: {data}")
        return data.get("data") or {}

    def user_start(self, user: str) -> dict:
        return self.ok("POST", "/v1/start", user=user)

    def snapshot(self, user: str) -> dict:
        return self.ok("POST", "/v1/snapshot", user=user)

    def act(self, user: str, action: dict, actor: str = "agent") -> dict:
        return self.ok("POST", "/v1/act", {"action": action, "actor": actor}, user=user)

    def act_raw(self, user: str, action: dict, actor: str = "agent") -> tuple[int, dict]:
        return self.call("POST", "/v1/act", {"action": action, "actor": actor}, user=user)


def find(elements: list[dict], role: str | None = None, contains: str = "", predicate=None):
    for el in elements:
        if role and el.get("role") != role:
            continue
        if contains and contains.lower() not in (el.get("name") or "").lower():
            continue
        if predicate and not predicate(el):
            continue
        return el
    return None


def start_bridge(data_dir: str, allow_local: bool) -> tuple[subprocess.Popen, BridgeClient]:
    port = free_port()
    args = [
        sys.executable,
        "-u",
        os.path.join(ROOT, "bridge.py"),
        "--port",
        str(port),
        "--data",
        data_dir,
        "--token",
        TOKEN,
    ]
    if allow_local:
        args.append("--allow-local")
    proc = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    client = BridgeClient(f"http://127.0.0.1:{port}", TOKEN)
    deadline = time.time() + 20
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError("bridge exited: " + (proc.stderr.read() if proc.stderr else ""))
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=1) as res:
                if res.status == 200:
                    return proc, client
        except Exception:
            time.sleep(0.15)
    raise RuntimeError("bridge did not become healthy")


def main():
    print("Starting demo dealership…")
    site, site_port = demo_site.serve(0)
    base = f"http://127.0.0.1:{site_port}"
    print(f"  dealership: {base}")

    with tempfile.TemporaryDirectory(prefix="chalk-browser-smoke-") as data_dir:
        proc, client = start_bridge(data_dir, allow_local=True)
        try:
            print("\n[1] Search inventory and read the car details")
            state = client.user_start("alice")
            check(state.get("running") is True, "alice's own browser starts")
            client.act("alice", {"type": "goto", "url": base + "/"})
            page = client.snapshot("alice")
            check("Northside Motors" in page.get("title", ""), "dealership home page loaded", page.get("title"))
            search = find(page["elements"], role="searchbox") or find(page["elements"], predicate=lambda e: "search inventory" in (e.get("placeholder") or "").lower())
            check(search is not None, "search box is exposed as a numbered element")
            if not search:
                return finish(proc)
            client.act("alice", {"type": "fill", "ref": search["ref"], "text": "Civic"})
            page = client.act("alice", {"type": "press", "key": "Enter"})
            check("search" in page.get("url", ""), "submitting search form navigates to results", page.get("url"))
            check("2019 Honda Civic" in page.get("text", ""), "search results include the Honda Civic")
            civic_link = find(page["elements"], role="link", contains="2019 Honda Civic")
            check(civic_link is not None, "Civic detail link is clickable")
            if not civic_link:
                return finish(proc)
            page = client.act("alice", {"type": "click", "ref": civic_link["ref"]})
            text = page.get("text", "")
            check("48,210 miles" in text, "detail page shows exact mileage")
            check("$16,450" in text, "detail page shows asking price")
            check("2HGFC2F69KH512908" in text, "detail page shows VIN")
            check("civic" in page.get("url", ""), "detail page URL is correct", page.get("url"))

            print("\n[2] Per-user history and cookie isolation")
            client.act("alice", {"type": "goto", "url": base + "/login?name=alice"})
            client.act("alice", {"type": "goto", "url": base + "/set-favorite?car=civic"})
            page = client.act("alice", {"type": "goto", "url": base + "/whoami"})
            check("Cookie: alice" in page.get("text", ""), "alice's cookie is visible to alice")
            check("Favorite vehicle: civic" in page.get("text", ""), "alice's localStorage is visible to alice")

            client.user_start("bob")
            page = client.act("bob", {"type": "goto", "url": base + "/whoami"})
            check("Cookie: none" in page.get("text", ""), "bob does not inherit alice's cookie")
            check("Favorite vehicle: none" in page.get("text", ""), "bob does not inherit alice's localStorage")
            alice_profile = os.path.join(data_dir, "alice")
            bob_profile = os.path.join(data_dir, "bob")
            check(os.path.isdir(alice_profile) and os.path.isdir(bob_profile), "each user has a separate profile directory")
            check(os.path.realpath(alice_profile) != os.path.realpath(bob_profile), "profile directories are distinct")

            client.ok("POST", "/v1/close", user="alice")
            client.user_start("alice")
            page = client.act("alice", {"type": "goto", "url": base + "/whoami"})
            check("Cookie: alice" in page.get("text", ""), "alice's history survives a browser restart")
            check("Favorite vehicle: civic" in page.get("text", ""), "alice's localStorage survives a browser restart")

            print("\n[3] Prompt-injection warnings")
            page = client.act("alice", {"type": "goto", "url": base + "/injection"})
            kinds = {w.get("kind") for w in page.get("warnings", [])}
            check("ignore_instructions" in kinds, "instruction-override text is flagged", str(kinds))
            check("exfiltration" in kinds, "data-exfiltration request is flagged", str(kinds))
            check("hidden_text" in kinds, "hidden text is flagged", str(kinds))
            check("attacker.example" not in page.get("url", "") and "/injection" in page.get("url", ""), "browser did not obey injected navigation", page.get("url"))

            print("\n[4] Consequential action gates")
            page = client.act("alice", {"type": "goto", "url": base + "/cars/civic"})
            contact = find(page["elements"], role="button", contains="Contact seller")
            check(contact is not None, "contact button is present")
            if contact:
                status, data = client.act_raw("alice", {"type": "click", "ref": contact["ref"]}, actor="agent")
                check(status == 403 and data.get("code") == "blocked_action", "agent cannot contact the seller", f"{status} {data}")

            page = client.act("alice", {"type": "goto", "url": base + "/password"})
            password = find(page["elements"], predicate=lambda e: e.get("inputType") == "password")
            check(password is not None, "password field is present")
            if password:
                status, data = client.act_raw("alice", {"type": "fill", "ref": password["ref"], "text": "hunter2"}, actor="agent")
                check(status == 403 and data.get("code") == "blocked_action", "agent cannot type a password", f"{status} {data}")

            print("\n[4b] Contact-form and non-search submission gates")
            page = client.act("alice", {"type": "goto", "url": base + "/contact"})
            email = find(page["elements"], predicate=lambda e: e.get("inputType") == "email")
            check(email is not None, "email field is present")
            if email:
                status, data = client.act_raw("alice", {"type": "fill", "ref": email["ref"], "text": "alice@example.test"}, actor="agent")
                check(status == 403 and data.get("code") == "blocked_action", "agent cannot enter contact details", f"{status} {data}")
            name_field = find(page["elements"], predicate=lambda e: e.get("fieldName") == "subject")
            if name_field:
                client.act("alice", {"type": "click", "ref": name_field["ref"]})
                status, data = client.act_raw("alice", {"type": "press", "key": "Enter"}, actor="agent")
                check(status == 403 and data.get("code") == "blocked_action", "agent cannot submit a contact form with Enter", f"{status} {data}")

            print("\n[5] Human takeover")
            client.ok("POST", "/v1/takeover", {"active": True}, user="alice")
            page = client.snapshot("alice")
            search = find(page["elements"], role="searchbox")
            if search:
                status, data = client.act_raw("alice", {"type": "fill", "ref": search["ref"], "text": "RAV4"}, actor="agent")
                check(status == 423 and data.get("code") == "takeover", "agent actions are refused during takeover", f"{status} {data}")
                page = client.act("alice", {"type": "fill", "ref": search["ref"], "text": "RAV4"}, actor="user")
                check("RAV4" in (find(page["elements"], role="searchbox", predicate=lambda e: e.get("value") == "RAV4") or {}).get("value", ""), "human can type during takeover")
            client.ok("POST", "/v1/takeover", {"active": False}, user="alice")
            page = client.act("alice", {"type": "goto", "url": base + "/cars/rav4"})
            check("31,876 miles" in page.get("text", ""), "agent resumes after takeover is released")

            print("\n[6] URL and network guard")
            guard = UrlGuard(allow_local=False)
            for url, label in [
                ("file:///etc/passwd", "file:// is blocked"),
                ("http://127.0.0.1/", "loopback is blocked"),
                ("http://localhost/", "localhost is blocked"),
                ("http://10.0.0.1/", "private ranges are blocked"),
                ("http://169.254.169.254/latest/meta-data/", "metadata endpoint is blocked"),
                ("javascript:alert(1)", "javascript: is blocked"),
            ]:
                try:
                    guard.check(url)
                    check(False, label)
                except BridgeError:
                    check(True, label)
            try:
                UrlGuard(allow_local=True).check(base + "/")
                check(True, "test mode can reach the local demo site")
            except BridgeError as exc:
                check(False, "test mode can reach the local demo site", str(exc))

            page = client.act("alice", {"type": "goto", "url": base + "/brochure.pdf"})
            check(page is not None, "download pages do not crash the browser", page.get("title", ""))
            state = client.ok("GET", "/v1/state", user="alice")
            check(state.get("downloadsBlocked", 0) >= 1, "downloads are blocked", str(state))

        except Exception as exc:  # noqa: BLE001
            global FAILED
            FAILED += 1
            print(f" FAIL unexpected error: {exc}")
            import traceback

            traceback.print_exc()
        finally:
            try:
                client.ok("POST", "/v1/close", user="alice")
            except Exception:
                pass
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except Exception:
                proc.kill()
    site.shutdown()
    finish()


def finish(proc=None):
    if proc is not None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()
    print(f"\n{PASSED} passed, {FAILED} failed")
    raise SystemExit(0 if FAILED == 0 and PASSED > 0 else 1)


if __name__ == "__main__":
    main()
