"""Drive the installed Codex CLI against the assistant endpoint fixture.

Usage: python3 -I codex_acceptance.py FIXTURE_BINARY

Codex runs with an isolated temporary CODEX_HOME, a file credential store, a loopback model
URL that is never called, `--no-browser` and BROWSER=/usr/bin/false. This script acts as the
browser by reading the sign-in page and as the operator by typing the code it shows. It never
prints a token, code or session ID.
"""
import json, os, queue, re, shutil, signal, subprocess, sys, tempfile, threading, time
import urllib.error, urllib.request
from pathlib import Path

BINARY = Path(sys.argv[1]).resolve()
CODEX = shutil.which("codex")
RESULTS = []


def check(name, ok, detail=""):
    RESULTS.append((name, bool(ok)))
    # Details only on failure: they can contain internal session identifiers.
    print(("PASS " if ok else "FAIL ") + name + (f" — {detail}" if detail and not ok else ""), flush=True)


class Fixture:
    def __init__(self, store, port=0, ttl=None):
        args = [str(BINARY), "--port", str(port), "--store", str(store)]
        if ttl:
            args += ["--access-ttl", str(ttl)]
        self.proc = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, text=True, bufsize=1)
        self.events, self.replies = [], queue.Queue()
        threading.Thread(target=self._pump, daemon=True).start()
        deadline = time.time() + 10
        while time.time() < deadline:
            ready = [e for e in self.events if e.get("event") in ("ready", "error")]
            if ready:
                break
            time.sleep(0.05)
        assert ready and ready[0]["event"] == "ready", ready
        self.resource = ready[0]["resource"]
        self.port = int(re.search(r":(\d+)/mcp$", self.resource).group(1))

    def _pump(self):
        for line in self.proc.stdout:
            m = json.loads(line)
            (self.replies.put if "reply" in m else self.events.append)(m)

    def cmd(self, **c):
        self.proc.stdin.write(json.dumps(c) + "\n"); self.proc.stdin.flush()
        return self.replies.get(timeout=10)["value"]

    def opens(self):
        return [e for e in self.events if e.get("event") == "open"]

    def stop(self):
        try:
            self.proc.stdin.write('{"cmd":"stop"}\n'); self.proc.stdin.flush()
            self.proc.wait(timeout=10)
        except Exception:
            self.proc.kill()


def home(root, name, url):
    h = root / name
    (h / "client").mkdir(parents=True)
    os.chmod(h, 0o700); os.chmod(h / "client", 0o700)
    (h / "client" / "config.toml").write_text(
        'model="fixture"\nmodel_provider="fixture"\nmcp_oauth_credentials_store="file"\n'
        '[model_providers.fixture]\nname="Local fixture"\nbase_url="http://127.0.0.1:1/v1"\n'
        'wire_api="responses"\n[features]\nplugins=false\n[analytics]\nenabled=false\n'
        f'[mcp_servers.datastratum]\nurl="{url}"\n')
    return h


def env(h):
    e = {k: os.environ[k] for k in ("PATH", "LANG", "TMPDIR") if k in os.environ}
    e.update(HOME=str(h), CODEX_HOME=str(h / "client"), BROWSER="/usr/bin/false")
    return e


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


def fetch(url):
    try:
        r = urllib.request.build_opener(NoRedirect).open(url, timeout=10)
        return r.status, r.read().decode(), None
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode(errors="replace"), e.headers.get("Location")


def login(h, fixture, trust):
    p = subprocess.Popen([CODEX, "mcp", "login", "datastratum", "--no-browser"], cwd=h, env=env(h),
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                         text=True, bufsize=1)
    lines = []
    threading.Thread(target=lambda: [lines.append(l) for l in p.stdout], daemon=True).start()
    url, end = None, time.time() + 20
    while not url and time.time() < end:
        for l in list(lines):
            m = re.search(r"(http://127\.0\.0\.1:\d+/authorize\?\S+)", l)
            url = url or (m and m.group(1))
        time.sleep(0.05)
    assert url, "no authorization URL"
    status, page, _ = fetch(url)
    assert status == 200, status
    login_id = re.search(r"login=([0-9a-f]+)", page).group(1)
    code = "".join(re.search(r"letter-spacing[^>]*>([^<]+)<", page).group(1).split())
    assert fixture.cmd(cmd="approve", login=login_id, code=code, trust=trust) == "Ok(())"
    status, _, location = fetch(f"http://127.0.0.1:{fixture.port}/authorize/status?login={login_id}")
    assert status == 302 and location and "code=" in location, status
    p.stdin.write(location + "\n"); p.stdin.flush()
    p.wait(timeout=20)
    return p.returncode == 0 and "Successfully logged in" in "".join(lines)


class Codex:
    def __init__(self, h):
        self.proc = subprocess.Popen([CODEX, "app-server", "--stdio"], cwd=h, env=env(h),
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, start_new_session=True, text=True, bufsize=1)
        self.replies, self.serial = queue.Queue(), 0
        self.lock = threading.Lock()
        self.waiting = {}
        threading.Thread(target=self._pump, daemon=True).start()
        self.request("initialize", {"clientInfo": {"name": "acceptance", "version": "1"},
                                    "capabilities": {"experimentalApi": True}})
        self.send({"method": "initialized"})

    def _pump(self):
        for line in self.proc.stdout:
            m = json.loads(line)
            if "id" in m and "method" not in m and m["id"] in self.waiting:
                self.waiting[m["id"]].put(m)

    def send(self, d):
        with self.lock:
            self.proc.stdin.write(json.dumps(d) + "\n"); self.proc.stdin.flush()

    def request(self, method, params, wait=60):
        with self.lock:
            self.serial += 1; me = self.serial
        q = self.waiting[me] = queue.Queue()
        self.send({"id": me, "method": method, "params": params})
        m = q.get(timeout=wait)
        return m.get("error") or m["result"]

    def thread(self):
        return self.request("thread/start", {"cwd": os.getcwd(), "ephemeral": True,
                                             "approvalPolicy": "never", "sandbox": "read-only"})["thread"]["id"]

    def status(self, t):
        return self.request("mcpServerStatus/list", {"threadId": t, "serverName": "datastratum"})

    def call(self, t, tool="whoami"):
        r = self.request("mcpServer/tool/call", {"server": "datastratum", "threadId": t, "tool": tool,
                                                  "arguments": {}}, wait=90)
        try:
            return json.loads(r["content"][0]["text"]), r
        except Exception:
            return None, r

    def close(self):
        try:
            self.proc.stdin.close(); self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(self.proc.pid, signal.SIGTERM); self.proc.wait(timeout=5)


def err_text(r):
    return json.dumps(r)[:200]


def main():
    root = Path(tempfile.mkdtemp(prefix="ds-assistant-codex-"))
    print(f"codex {subprocess.run([CODEX, '--version'], capture_output=True, text=True).stdout.strip()}")
    try:
        # 1. What Codex sends before a conversation, and session-only trust.
        f = Fixture(root / "store1.json")
        h = home(root, "session", f.resource)
        check("login with session-only trust", login(h, f, "session"))
        check("login opens no MCP session", len(f.opens()) == 0)
        for args in (["mcp", "list"], ["mcp", "get", "datastratum"]):
            subprocess.run([CODEX, *args], cwd=h, env=env(h), capture_output=True, timeout=30)
        check("`codex mcp list/get` open no MCP session", len(f.opens()) == 0)
        c = Codex(h)
        time.sleep(2)
        check("app-server start without a thread opens no session", len(f.opens()) == 0,
              f"{len(f.opens())} opened")
        t1 = c.thread()
        st = c.status(t1)
        tools = [list(s.get("tools", {})) for s in st.get("data", [])]
        check("first thread opens the session and lists tools", len(f.opens()) == 1 and "whoami" in tools[0], str(tools))
        who, _ = c.call(t1)
        check("session-only call succeeds", who and who["trust"] == "sessionOnly")
        t2 = c.thread()
        who2, raw2 = c.call(t2)
        check("second conversation is refused under session-only trust", who2 is None,
              err_text(raw2))
        c.close()
        time.sleep(1)
        fam = f.cmd(cmd="families")
        check("closing Codex ends session-only trust", fam == [], str(fam))
        c = Codex(h); t = c.thread()
        st = c.status(t)
        check("a later conversation must sign in again",
              [s.get("authStatus") for s in st.get("data", [])] == ["notLoggedIn"], err_text(st))
        c.close()
        f.stop()

        # 2. Remembered trust with short access tokens: sessions, refresh across processes,
        # revocation of one session, restart and revocation of trust.
        store = root / "store2.json"
        f = Fixture(store, ttl=20)
        h = home(root, "remembered", f.resource)
        check("login with trust until revoked", login(h, f, "until"))
        p1, p2 = Codex(h), Codex(h)
        a1, a2 = p1.thread(), p1.thread()
        b1 = p2.thread()
        s_a1, _ = p1.call(a1); s_a2, _ = p1.call(a2); s_b1, _ = p2.call(b1)
        ids = {s_a1["session"], s_a2["session"], s_b1["session"]}
        check("three conversations in two processes hold three sessions", len(ids) == 3)
        check("one token family serves them", len({s_a1["family"], s_a2["family"], s_b1["family"]}) == 1)
        time.sleep(7)
        again, _ = p1.call(a1)
        check("a call after 7 idle seconds reuses the session", again and again["session"] == s_a1["session"])
        time.sleep(16)
        r1, raw = p1.call(a1)
        check("process 1 refreshes after access expiry", r1 is not None, err_text(raw))
        time.sleep(35)
        r2, raw = p2.call(b1)
        check("process 2 refreshes 35 s later without losing trust", r2 is not None, err_text(raw))
        fam = f.cmd(cmd="families")
        check("the family survives staggered refreshes", len(fam) == 1 and not fam[0]["disabled"], str(fam))
        time.sleep(21)
        out = {}
        ta = threading.Thread(target=lambda: out.setdefault("p1", p1.call(a2)))
        tb = threading.Thread(target=lambda: out.setdefault("p2", p2.call(b1)))
        ta.start(); tb.start(); ta.join(); tb.join()
        check("simultaneous refreshes in two processes both succeed",
              out["p1"][0] is not None and out["p2"][0] is not None,
              err_text(out["p1"][1]) + " | " + err_text(out["p2"][1]))
        outcomes = [re.search(r'outcome: "(\w+)"', e["detail"]).group(1) for e in f.events
                    if e.get("event") == "audit" and "TokenRefresh" in e["detail"]]
        print(f"refresh outcomes: { {o: outcomes.count(o) for o in sorted(set(outcomes))} }")
        check("no refresh was treated as reuse", "reuse" not in outcomes and "unknown" not in outcomes)
        # Revoke one session.
        cur, _ = p1.call(a1)
        check("revoke one session", f.cmd(cmd="revoke_session", id=cur["session"]) is True)
        after, raw = p1.call(a1)
        check("that conversation reconnects as a new session",
              after is not None and after["session"] != cur["session"], err_text(raw))
        other, _ = p1.call(a2)
        check("the other conversation keeps its session", other and other["session"] == s_a2["session"])
        # Restart the endpoint on the same port with the same store.
        f.stop()
        f = Fixture(store, port=f.port, ttl=20)
        back, raw = p1.call(a2)
        check("after a restart Codex reconnects without signing in", back is not None and back["session"] != s_a2["session"], err_text(raw))
        # Revoke trust while a call is running.
        fam_id = f.cmd(cmd="families")[0]["id"]
        slow = {}
        ts = threading.Thread(target=lambda: slow.setdefault("r", p2.call(b1, "slow"))); ts.start()
        time.sleep(2)
        f.cmd(cmd="revoke_family", id=fam_id)
        ts.join(timeout=30)
        check("revoking trust ends the running call", slow.get("r") and slow["r"][0] is None, err_text(slow.get("r")))
        later, raw = p1.call(a2)
        check("later calls require sign-in", later is None and "authentication required" in json.dumps(raw).lower(), err_text(raw))
        check("no session remains", f.cmd(cmd="sessions") == [])
        st = p1.status(p1.thread())
        check("Codex reports not logged in", [s.get("authStatus") for s in st.get("data", [])] == ["notLoggedIn"], err_text(st))
        p1.close(); p2.close()
        stored = json.loads(store.read_text())
        check("the store keeps no revoked family", stored == [], str(len(stored)))
        f.stop()
    finally:
        shutil.rmtree(root, ignore_errors=True)
    failed = [n for n, ok in RESULTS if not ok]
    print(f"{len(RESULTS) - len(failed)}/{len(RESULTS)} passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
