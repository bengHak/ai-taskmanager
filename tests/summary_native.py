"""Optional Mac test fixture. Real Codex, only a synthetic login and loopback HTTP.

Used by summary_desktop.py --native-codex. No production environment override,
credential lookup, or replacement of the app-server protocol.
"""
import base64
import datetime
import http.server
import json
from pathlib import Path
import shlex
import subprocess
import threading
import time


class Provider(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send_bytes(self, body, content_type):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        value = {}
        if self.path.endswith("/accounts/check"):
            value = {"accounts": [{"id": "fixture", "name": "Synthetic", "workspace_backend_origin": "https://chatgpt.com",
                                   "account_routing_override": "NO_CONSTRAINT"}]}
        self.send_bytes(json.dumps(value).encode(), "application/json")

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.headers.get("Content-Encoding") == "zstd":
            import compression.zstd
            body = compression.zstd.decompress(body)
        if not self.path.endswith("/responses"):
            self.send_bytes(b"{}", "application/json")
            return
        data = json.loads(body)
        assert data["model"] == "gpt-5.3-codex" and not data.get("tools")
        assert "PRIVATE" not in json.dumps(data)
        messages = data["input"]
        assert [m["role"] for m in messages] == ["developer", "developer", "user"]
        record = json.loads(messages[-1]["content"][0]["text"])
        assert set(record) == {"language", "request", "operation", "public_update"}
        assert record["language"] == "en" and record["operation"] == "edit"
        self.server.requests.append(record)
        with (self.server.profile / "calls").open("a") as f:
            print(json.dumps([data["model"], record]), file=f)
        answer = {"Add a duplicate charge test for payment retry": "Adding tests to prevent duplicate charges during payment retries.",
                  "Check monthly invoice export": "Checking CSV export formatting for monthly invoices."}[record["request"]]
        item = dict(type="message", id="msg_test", role="assistant", phase="final_answer", status="completed",
                    content=[dict(type="output_text", text=answer, annotations=[])])
        events = [
            dict(type="response.created", response=dict(id="r", status="in_progress", output=[])),
            dict(type="response.output_item.added", output_index=0, item=dict(item, content=[])),
            dict(type="response.output_text.delta", output_index=0, content_index=0, item_id="msg_test", delta=answer),
            dict(type="response.output_item.done", output_index=0, item=item),
            dict(type="response.completed", response=dict(id="r", status="completed", output=[item])),
        ]
        self.send_bytes("".join("data: "+json.dumps(e)+"\n\n" for e in events).encode(), "text/event-stream")


def sandboxed_provider(home, cli, env):
    assert cli.is_absolute() and cli.is_file()
    profile = home / ".codex"
    profile.mkdir()
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider)
    server.requests = []
    server.profile = profile
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port = server.server_port
    # Only this test's HTTP server is reachable, even if configuration is ignored.
    sandbox = f'''(version 1)
(allow default)
(deny network*)
(allow network-outbound (remote ip "localhost:{port}"))
(deny mach-lookup (global-name "com.apple.securityd") (global-name "com.apple.security.agent"))
'''
    wrapper = home / "codex"
    wrapper.write_text("#!/bin/sh\nexec /usr/bin/sandbox-exec -p " + shlex.quote(sandbox) + " " + shlex.quote(str(cli)) + ' "$@"\n')
    url = f"http://127.0.0.1:{port}/v1"
    (profile/"config.toml").write_text(f'chatgpt_base_url = "{url}"\nopenai_base_url = "{url}"\ncli_auth_credentials_store = "file"\n[analytics]\nenabled = false\n')
    claims = {"email": "fixture@example.invalid", "https://api.openai.com/auth": {
        "chatgpt_plan_type": "plus", "chatgpt_account_id": "fixture", "chatgpt_user_id": "fixture-user"}}
    marker = "synthetic." + base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=") + ".fixture"
    (profile/"auth.json").write_text(json.dumps(dict(auth_mode="chatgpt", tokens=dict(
        id_token=marker, access_token="synthetic-opaque-value", refresh_token="synthetic", account_id="fixture"),
        last_refresh=datetime.datetime.now(datetime.timezone.utc).isoformat())))
    # Initialize the installed CLI's actual SQLite schema, then seed native rows.
    with subprocess.Popen([wrapper, "app-server"], stdin=-1, stdout=-1, stderr=-3, text=True, cwd=home, env=env) as proc:
        try:
            print(json.dumps(dict(id=1, method="initialize", params=dict(
                clientInfo=dict(name="aitm_fixture", version="1"), capabilities={}))), file=proc.stdin, flush=True)
            print('{"method":"initialized"}', file=proc.stdin, flush=True)
            print('{"id":2,"method":"thread/list","params":{"limit":1}}', file=proc.stdin, flush=True)
            for _ in range(150):
                if (profile / "state_5.sqlite").is_file():
                    time.sleep(.8)
                    break
                time.sleep(.1)
            assert (profile / "state_5.sqlite").is_file()
        finally:
            proc.kill()
    return server
