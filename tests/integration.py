#!/usr/bin/env python3
"""Disposable same-UID local integration test. Uses only the standard library."""
import base64
import hashlib
import http.client
import json
import os
from pathlib import Path
import socket
import sqlite3
import statistics
import struct
import subprocess
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target" / os.environ.get("SUPERJAR_TEST_BUILD", "debug")
PROTOCOL = "superjar-terminal.v1"


class WebSocket:
    def __init__(self, port, path, cookie, origin):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=5)
        self.sock.settimeout(5)
        self.reader = self.sock.makefile("rb")
        key = base64.b64encode(os.urandom(16)).decode()
        request = (
            f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n"
            f"Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {PROTOCOL}\r\n"
            f"Origin: {origin}\r\nCookie: {cookie}\r\n\r\n"
        )
        self.sock.sendall(request.encode())
        status = self.reader.readline().decode()
        headers = {}
        while (line := self.reader.readline()) != b"\r\n":
            if not line:
                break
            name, value = line.decode().split(":", 1)
            headers[name.lower()] = value.strip()
        self.status = int(status.split()[1])
        if self.status == 101:
            expected = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
            assert headers["sec-websocket-accept"] == expected
            assert headers["sec-websocket-protocol"] == PROTOCOL

    def send(self, opcode, data=b""):
        size = len(data)
        header = bytes([0x80 | opcode])
        if size < 126:
            header += bytes([0x80 | size])
        elif size < 65536:
            header += bytes([0xFE]) + struct.pack("!H", size)
        else:
            header += bytes([0xFF]) + struct.pack("!Q", size)
        mask = os.urandom(4)
        self.sock.sendall(header + mask + bytes(value ^ mask[i % 4] for i, value in enumerate(data)))

    def control(self, body):
        self.send(1, json.dumps(body).encode())

    def read(self):
        first = self.reader.read(2)
        if len(first) < 2:
            return 8, b""
        opcode, size = first[0] & 15, first[1] & 127
        if size == 126:
            size = struct.unpack("!H", self.reader.read(2))[0]
        elif size == 127:
            size = struct.unpack("!Q", self.reader.read(8))[0]
        return opcode, self.reader.read(size)

    def until(self, predicate, seconds=5):
        deadline = time.monotonic() + seconds
        buffer = b""
        while time.monotonic() < deadline:
            self.sock.settimeout(max(0.1, deadline - time.monotonic()))
            try:
                opcode, data = self.read()
            except ConnectionResetError:
                if predicate(8, b""):
                    return b""
                raise
            except TimeoutError as exc:
                raise AssertionError(f"message timeout; received {buffer[-400:]!r}") from exc
            if opcode == 9:
                self.send(10, data)
            elif opcode == 2:
                buffer += data
                if predicate(opcode, buffer):
                    return buffer
            elif opcode == 8:
                try:
                    self.send(8, data)
                except OSError:
                    pass
                if predicate(opcode, data):
                    return data
                raise AssertionError("websocket closed unexpectedly")
            elif predicate(opcode, data):
                return data
        raise AssertionError("message timeout")

    def close(self):
        self.reader.close()
        self.sock.close()


def main():
    assert os.getuid() != 0, "run this test as a non-root user"
    with tempfile.TemporaryDirectory(prefix="superjar-test-") as temp:
        root = Path(temp)
        workspace = root / "workspace"
        workspace.mkdir()
        config = root / "config.toml"
        tmux_socket = root / "tmux.sock"
        worker_socket = root / "worker.sock"
        owner_workspace = root / "owner-workspace"
        owner_workspace.mkdir()
        owner_worker_socket = root / "owner-worker.sock"
        owner_tmux_socket = root / "owner-tmux.sock"
        with socket.socket() as binding:
            binding.bind(("127.0.0.1", 0))
            port = binding.getsockname()[1]
        origin = f"http://127.0.0.1:{port}"
        config.write_text(f'''listen = "127.0.0.1:{port}"
origin = "{origin}"
device = "test-device"
database = "{root / "db.sqlite"}"
worker_socket = "{worker_socket}"
worker_uid = {os.getuid()}
max_sessions = 4
max_connections = 2
audit_days = 30
local_development = true
''')
        command = [str(BIN / "terminal-server"), "--config", str(config)]
        worker_cmd = [
            str(BIN / "terminal-worker"), "--socket", str(worker_socket),
            "--tmux-socket", str(tmux_socket), "--workspace", str(workspace),
            "--server-uid", str(os.getuid()), "--local-development",
        ]
        def enroll(name, role):
            output = subprocess.check_output(command + ["enroll", "--name", name, "--role", role], text=True)
            return output.splitlines()[0].split()[-1], output.splitlines()[1].split()[-1]

        def request(method, path, status=200, cookie="", csrf="", body=None, key=None, request_origin=origin):
            headers = {"Origin": request_origin}
            if cookie:
                headers["Cookie"] = cookie
            if csrf:
                headers["X-CSRF-Token"] = csrf
            if key:
                headers["Idempotency-Key"] = key
            if body is not None:
                headers["Content-Type"] = "application/json"
                body = json.dumps(body)
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            try:
                conn.request(method, path, body, headers)
                response = conn.getresponse()
                content = response.read()
                assert response.status == status, (method, path, response.status, status, content[:150])
                return json.loads(content) if content and "json" in response.getheader("Content-Type", "") else content, response.getheader("Set-Cookie")
            finally:
                conn.close()

        def login(key):
            _, cookie = request("POST", "/api/v1/login", 204, body={"key": key})
            cookie = cookie.split(";")[0]
            info, _ = request("GET", "/api/v1/me", cookie=cookie)
            return cookie, info["csrf"]

        def wait_ready():
            for _ in range(100):
                try:
                    request("GET", "/healthz")
                    return
                except OSError:
                    time.sleep(0.05)
            raise RuntimeError("server did not start")

        def wait_detached(session_id, cookie):
            for _ in range(100):
                current, _ = request("GET", "/api/v1/sessions/" + session_id, cookie=cookie)
                if current["state"] == "detached":
                    return
                time.sleep(0.05)
            raise AssertionError("controller did not detach")

        owner_id, owner_key = enroll("Owner", "owner")
        _, other_owner_key = enroll("Other Owner", "owner")
        with config.open("a") as output:
            output.write(f'\n[owner_profile]\nprincipal_id = "{owner_id}"\nworker_socket = "{owner_worker_socket}"\nworker_uid = {os.getuid()}\n')
        dot_id, dot_key = enroll("Dot", "dot")
        _, other_key = enroll("Other", "dot")
        env = {"HOME":str(workspace),"PATH":"/usr/bin:/bin","LANG":"C.UTF-8","USER":"test","SHELL":"/bin/bash"}
        worker = subprocess.Popen(worker_cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        owner_worker_cmd = [
            str(BIN / "terminal-worker"), "--socket", str(owner_worker_socket),
            "--tmux-socket", str(owner_tmux_socket), "--workspace", str(owner_workspace),
            "--server-uid", str(os.getuid()), "--local-development",
        ]
        owner_worker = subprocess.Popen(owner_worker_cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        server = subprocess.Popen(command + ["serve"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        def rss_mib(pid):
            for line in Path(f"/proc/{pid}/status").read_text().splitlines():
                if line.startswith("VmRSS:"):
                    return int(line.split()[1])/1024
            raise AssertionError("RSS unavailable")

        try:
            wait_ready()
            idle_rss = rss_mib(server.pid)
            assert b"/assets/app.js" in request("GET", "/")[0]
            assert len(request("GET", "/assets/app.js")[0]) > 100_000
            assert len(request("GET", "/assets/app.css")[0]) > 1_000
            request("GET", "/api/v1/sessions", 401)
            request("GET", "/api/v1/me", 401, cookie="sj_local=" + "0" * 64)
            request("POST", "/api/v1/login", 403, body={"key": dot_key}, request_origin="https://invalid.example")
            dc, ds = login(dot_key)
            oc, os_csrf = login(owner_key)
            other, other_csrf = login(other_key)
            other_owner, other_owner_csrf = login(other_owner_key)
            assert request("GET", "/api/v1/me", cookie=oc)[0]["profile_id"] == "owner-default"
            assert request("GET", "/api/v1/me", cookie=dc)[0]["profile_id"] == "dot-default"
            assert request("GET", "/api/v1/me", cookie=other_owner)[0]["profile_id"] is None
            owner_body={"label":"owner-shell","profile_id":"owner-default"}
            request("POST", "/api/v1/sessions", 403, dc, ds, owner_body, "wrong")
            request("POST", "/api/v1/sessions", 403, other_owner, other_owner_csrf, owner_body, "unbound")
            request("POST", "/api/v1/sessions", 403, oc, os_csrf, {"label":"wrong","profile_id":"dot-default"}, "wrong")
            request("POST", "/api/v1/sessions", 403, dc, body={"label":"build","profile_id":"dot-default"}, key="x")
            body = {"label":"build", "profile_id":"dot-default"}
            session, _ = request("POST", "/api/v1/sessions", 201, dc, ds, body, "create")
            duplicate, _ = request("POST", "/api/v1/sessions", 200, dc, ds, body, "create")
            assert session["id"] == duplicate["id"]
            request("POST", "/api/v1/sessions", 409, dc, ds, {"label":"other","profile_id":"dot-default"}, "create")
            sid = session["id"]
            base = "/api/v1/sessions/" + sid
            request("GET", base, 404, other)
            request("POST", base + "/terminate", 404, other, other_csrf, {"confirm": True})
            request("POST", base + "/terminate", 400, dc, ds, {"confirm": False})
            request("POST", base + "/delete", 409, dc, ds, {"confirm": True})
            request("POST", base + "/delete", 404, other, other_csrf, {"confirm": True})
            request("GET", "/api/v1/status", 403, dc)
            status, _ = request("GET", "/api/v1/status", 200, oc)
            assert status["worker_healthy"] and status["owner_worker_healthy"]
            bad = WebSocket(port, base + "/terminal", dc, "https://invalid.example")
            assert bad.status == 403
            bad.close()
            request("POST", base + "/attach", 403, oc, os_csrf)

            def attach(cookie=dc, csrf=ds, proof=None, session_base=None):
                start = time.monotonic()
                path = session_base or base
                if proof is None:
                    proof = request("POST", path + "/attach", 200, cookie, csrf)[0]["nonce"]
                ws = WebSocket(port, path + "/terminal", cookie, origin)
                assert ws.status == 101
                ws.control({"type":"attach","nonce":proof,"cols":100,"rows":26})
                ws.until(lambda opcode, data: opcode == 1 and json.loads(data).get("state") == "ready")
                return ws, proof, time.monotonic()-start

            ws, proof, _ = attach()
            ws.send(2, b"printf 'NATIVE_%s\\n' READY; pwd; id -u\r")
            output = ws.until(lambda opcode, data: opcode == 2 and b"NATIVE_READY" in data and str(workspace).encode() in data)
            assert str(workspace).encode() in output
            ws.control({"type":"resize","cols":111,"rows":37})
            time.sleep(0.3)
            ws.send(2, b"stty size\r")
            ws.until(lambda opcode,data: opcode==2 and b"37 111" in data)
            request("POST", base + "/attach", 409, dc, ds)
            exit_session, _ = request("POST", "/api/v1/sessions", 201, other, other_csrf, {"label":"exit","profile_id":"dot-default"}, "exit")
            exit_base = "/api/v1/sessions/" + exit_session["id"]
            ended_ws, _, _ = attach(other, other_csrf, session_base=exit_base)
            two_writer_rss = rss_mib(server.pid)
            blocked = WebSocket(port, base + "/terminal", dc, origin)
            assert blocked.status == 429
            blocked.close()
            ended_ws.send(2,b"exit\r")
            ended_ws.until(lambda opcode,data: opcode==1 and json.loads(data).get("state")=="session_ended")
            ended_ws.close()
            detail, _ = request("GET", exit_base, cookie=other)
            assert detail["state"] == "ended"
            request("POST", exit_base + "/delete", 400, other, other_csrf, {"confirm": False})
            request("POST", exit_base + "/delete", 403, other, body={"confirm": True})
            request("POST", exit_base + "/delete", 204, other, other_csrf, {"confirm": True})
            request("GET", exit_base, 404, other)
            request("POST", "/api/v1/sessions", 404, other, other_csrf, {"label":"exit","profile_id":"dot-default"}, "exit")

            owner_session, _ = request("POST", "/api/v1/sessions", 201, oc, os_csrf, owner_body, "owner-create")
            assert owner_session["profile_id"] == "owner-default"
            owner_base = "/api/v1/sessions/" + owner_session["id"]
            request("GET", owner_base, 404, dc)
            request("GET", owner_base, 404, other_owner)
            request("POST", owner_base + "/takeover", 404, dc, ds, {"confirm": True})
            request("POST", owner_base + "/delete", 404, dc, ds, {"confirm": True})
            owner_ws, _, _ = attach(oc, os_csrf, session_base=owner_base)
            owner_ws.send(2, b"printf 'OWNER_%s\\n' READY; pwd\r")
            owner_ws.until(lambda opcode,data: opcode==2 and b"OWNER_READY" in data and str(owner_workspace).encode() in data)
            # Both profiles remain live across a full reconciliation interval.
            time.sleep(5.3)
            assert request("GET", base, cookie=dc)[0]["state"] == "running"
            assert request("GET", owner_base, cookie=oc)[0]["state"] == "running"
            owner_ws.send(2,b"exit\r")
            owner_ws.until(lambda opcode,data: opcode==1 and json.loads(data).get("state")=="session_ended")
            owner_ws.close()
            request("POST", owner_base + "/delete", 204, oc, os_csrf, {"confirm": True})
            assert all(item["id"] != owner_session["id"] for item in request("GET", "/api/v1/sessions", cookie=oc)[0])
            ws.send(2, "printf 'UNICODE_\\u03bb\\n'\r".encode())
            ws.until(lambda opcode,data: opcode==2 and "UNICODE_λ".encode() in data)
            ws.send(2, b"sleep 30\r")
            time.sleep(0.2)
            ws.send(2, b"\x03")
            ws.send(2, b"printf 'INTERRUPT_%s\\n' OK\r")
            ws.until(lambda opcode,data: opcode==2 and b"INTERRUPT_OK" in data)
            soak_seconds = int(os.environ.get("SUPERJAR_SOAK_SECONDS", "2"))
            assert 1 <= soak_seconds <= 86400
            ws.send(2, f"sleep {soak_seconds}; printf persisted > persisted.txt\r".encode())
            ws.close()
            wait_detached(sid, dc)
            time.sleep(soak_seconds + 0.2)
            assert (workspace / "persisted.txt").read_text() == "persisted"
            replay = WebSocket(port, base + "/terminal", dc, origin)
            replay.control({"type":"attach","nonce":proof,"cols":100,"rows":26})
            replay.until(lambda opcode,data: opcode==8)
            replay.close()

            timings = []
            for _ in range(20):
                ws, _, timing = attach()
                timings.append(timing)
                ws.close()
                wait_detached(sid, dc)
            server.terminate()
            server.wait(timeout=5)
            server = subprocess.Popen(command + ["serve"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            wait_ready()
            ws, _, _ = attach()
            ws.send(2, b"cat persisted.txt; printf '\\n'\r")
            ws.until(lambda opcode, data: opcode==2 and b"persisted" in data)
            takeover = request("POST", base + "/takeover", 200, oc, os_csrf, {"confirm":True})[0]
            ws.until(lambda opcode,data: opcode==8)
            ws.close()
            ow, _, _ = attach(oc, os_csrf, takeover["nonce"])
            ow.close()
            wait_detached(sid, oc)
            ws, _, _ = attach()
            ws.send(2, b"printf 'REVOCATION_%s\\n' BEGIN; sleep 1; printf alive > revoked.txt\r")
            ws.until(lambda opcode,data: opcode==2 and b"REVOCATION_BEGIN" in data)
            start = time.monotonic()
            request("POST", "/api/v1/admin/principals/" + dot_id + "/revoke", 204, oc, os_csrf, {"confirm":True})
            ws.until(lambda opcode,data: opcode==8)
            assert time.monotonic()-start < 5
            ws.close()
            request("GET", base, 401, dc)
            detail, _ = request("GET", base, cookie=oc)
            assert detail["state"] == "detached"
            time.sleep(1.2)
            assert (workspace / "revoked.txt").read_text() == "alive"
            request("POST", base + "/terminate", 202, oc, os_csrf, {"confirm":True})
            detail, _ = request("GET", base, cookie=oc)
            assert detail["state"] == "ended"
            request("POST", base + "/delete", 204, oc, os_csrf, {"confirm": True})
            request("GET", base, 404, oc)
            with sqlite3.connect(root / "db.sqlite") as db:
                assert db.execute("SELECT count(*) FROM terminal_sessions").fetchone()[0] == 3
                assert db.execute("SELECT count(*) FROM session_deletions").fetchone()[0] == 3
                audit = db.execute("SELECT actor,action,outcome FROM audit_events").fetchall()
                assert any(row[1] == "revoke" for row in audit)
                assert any(row[1] == "attach" and row[2] == "ok" for row in audit)
                assert sum(row[1] == "delete" and row[2] == "ok" for row in audit) == 3
            print(f"PASS: embedded assets, real PTY, Unicode, Ctrl+C, resize, 2 writers, quota, persisted workload, 20 reattachments, restart, takeover, auth, origin, idempotency, revocation, termination, shell exit, independent Owner profile, authorized session deletion. Attach median {statistics.median(timings):.3f}s; p95 {sorted(timings)[18]:.3f}s. Web daemon RSS: idle {idle_rss:.1f} MiB, two clients {two_writer_rss:.1f} MiB.")
        finally:
            server.terminate()
            server.wait(timeout=5)
            subprocess.run(["tmux", "-S", str(tmux_socket), "kill-server"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            worker.terminate()
            worker.wait(timeout=5)
            subprocess.run(["tmux", "-S", str(owner_tmux_socket), "kill-server"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            owner_worker.terminate()
            owner_worker.wait(timeout=5)


if __name__ == "__main__":
    main()
