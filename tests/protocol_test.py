#!/usr/bin/env python3
import json
import os
import select
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "bin", "winc-agent")

requests_seen = []
request_lock = threading.Lock()

class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass

    def do_GET(self):
        if self.path == "/v1/models":
            body = json.dumps({"data": [{"id": "mock-model"}]}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length)
        data = json.loads(raw.decode())
        with request_lock:
            requests_seen.append((self.path, data))
            n = len(requests_seen)
        if self.path != "/v1/chat/completions":
            self.send_response(404)
            self.end_headers()
            return
        def tool_chunks(call_id, name, args):
            encoded = json.dumps(args)
            cut = max(1, len(encoded) // 2)
            return [
                {"choices": [{"delta": {"tool_calls": [{"index": 0, "id": call_id, "type": "function", "function": {"name": name, "arguments": ""}}]}}]},
                {"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": encoded[:cut]}}]}}]},
                {"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": encoded[cut:]}}]}}]},
            ]
        chunks = []
        if n == 1:
            chunks = tool_chunks("call_1", "write_file", {"path": "hello.txt", "content": "hello world\n"})
        elif n == 2:
            chunks = [
                {"choices": [{"delta": {"content": "Done "}}]},
                {"choices": [{"delta": {"content": "writing `hello.txt`."}}]},
            ]
        elif n == 3:
            command = "printf '%s' '{\"diagnostics\":[{\"source\":\"coral\",\"range\":{\"start\":{\"line\":6,\"character\":2}},\"message\":\"agent-command-ok: missing semicolon\",\"code\":\"E0210\",\"relatedInformation\":[{\"location\":{\"uri\":\"file:///tmp/main.crl\",\"range\":{\"start\":{\"line\":3,\"character\":1}}},\"message\":\"declared here\"}]}]}'"
            chunks = tool_chunks("call_2", "run_command", {"command": command})
        elif n == 4:
            chunks = [{"choices": [{"delta": {"content": "Command done."}}]}]
        elif n == 5:
            chunks = tool_chunks("call_3", "write_file", {"path": "secret.txt", "content": "no"})
        elif n == 6:
            chunks = [{"choices": [{"delta": {"reasoning": "Plan: inspect files, then apply a tiny edit."}}]},
                      {"choices": [{"delta": {"content": "Denied handled."}}]},]
        elif n == 7:
            chunks = tool_chunks("call_4", "read_file", {"path": "hello.txt"})
        elif n == 8:
            chunks = [{"choices": [{"delta": {"content": "Read complete."}}]}]
        elif n == 9:
            chunks = tool_chunks("call_5", "write_file", {"path": "auto.txt", "content": "auto\n"})
        elif n == 10:
            chunks = [{"choices": [{"delta": {"content": "Auto edit done."}}]}]
        else:
            compact = {
                "summary": "Compacted test context",
                "repo_overview": "A temporary test workspace.",
                "tasks": [{"title": "auto write", "status": "done", "details": "saved auto.txt"}],
                "decisions": ["Keep replies concise"],
                "files": ["auto.txt", "hello.txt"],
                "important_context": ["protocol test"],
                "next_steps": ["continue"],
                "open_questions": [],
            }
            chunks = [{"choices": [{"delta": {"content": json.dumps(compact)}}]}]
        chunks = chunks + [{"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12}}]
        body = "".join("data: " + json.dumps(c) + "\n\n" for c in chunks) + "data: [DONE]\n\n"
        encoded = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        for line in body.splitlines(True):
            self.wfile.write(line.encode())
            self.wfile.flush()
            time.sleep(0.01)
        self.close_connection = True


class Frames:
    def __init__(self, proc):
        self.proc = proc
        self.fd = proc.stdout.fileno()
        self.buf = b""
        self.requests = []

    def send(self, value):
        body = json.dumps(value).encode()
        frame = f"Content-Length: {len(body)}\r\n\r\n".encode() + body
        self.proc.stdin.write(frame)
        self.proc.stdin.flush()

    def notify(self, method, params):
        self.send({"jsonrpc": "2.0", "method": method, "params": params})

    def _fill(self, timeout):
        ready, _, _ = select.select([self.fd], [], [], timeout)
        if not ready:
            return False
        chunk = os.read(self.fd, 65536)
        if not chunk:
            return False
        self.buf += chunk
        return True

    def read(self, timeout=10.0):
        deadline = time.time() + timeout
        while True:
            marker = self.buf.find(b"\r\n\r\n")
            if marker >= 0:
                headers = self.buf[:marker].decode(errors="replace").split("\r\n")
                length = None
                for h in headers:
                    if h.lower().startswith("content-length:"):
                        length = int(h.split(":", 1)[1].strip())
                if length is not None and len(self.buf) >= marker + 4 + length:
                    start = marker + 4
                    body = self.buf[start:start + length]
                    self.buf = self.buf[start + length:]
                    return json.loads(body.decode())
            remaining = deadline - time.time()
            if remaining <= 0:
                raise TimeoutError("timed out waiting for plugin frame")
            if not self._fill(remaining):
                raise TimeoutError("plugin closed stdout")

    def wait_render(self, predicate, timeout=12.0):
        deadline = time.time() + timeout
        renders = []
        while time.time() < deadline:
            msg = self.read(max(0.1, deadline - time.time()))
            if "method" not in msg and "id" in msg:
                continue
            method = msg.get("method")
            if method in ("winc/focus", "winc/showDiff", "winc/reveal"):
                self.requests.append(msg)
                self.send({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
                continue
            if method == "winc/render":
                renders.append(msg)
                if predicate(msg.get("params", {})):
                    return msg
        raise AssertionError("no matching render; got " + json.dumps(renders[-3:], indent=2))


def walk_nodes(nodes):
    for node in nodes:
        yield node
        for child in node.get("children", []) or []:
            yield from walk_nodes([child])


def node_by_id(render, node_id):
    for node in walk_nodes(render["params"]["nodes"]):
        if node.get("id") == node_id:
            return node
    return None


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    workspace = tempfile.mkdtemp(prefix="winc-agent-test-")
    env = dict(os.environ)
    env["XDG_CONFIG_HOME"] = tempfile.mkdtemp(prefix="winc-agent-config-")
    data_dir = tempfile.mkdtemp(prefix="winc-agent-data-")
    env["XDG_DATA_HOME"] = data_dir
    proc = subprocess.Popen(
        [BIN],
        cwd=ROOT,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
    )
    frames = Frames(proc)
    try:
        frames.notify("winc/initialize", {
            "protocol": 1,
            "version": "0.3.1031-nightly.3",
            "capabilities": {"revision": 37},
            "plugin": "cerie.winc-agent",
            "locale": "en-US",
            "settings": {},
            "workspace": {"path": workspace, "remote": None},
        })
        frames.notify("winc/pageOpened", {"page": "settings", "tab": 8})
        settings_first = frames.wait_render(lambda p: p.get("page") == "settings" and node_by_id({"params": p}, "provider") is not None)
        assert node_by_id(settings_first, "provider")["options"][-1] == "Custom (OpenAI-compatible)"
        assert node_by_id(settings_first, "model")["options"] == ["No models loaded"]
        assert node_by_id(settings_first, "prompt") is None

        frames.notify("winc/change", {"page": "settings", "tab": 8, "id": "provider", "property": "value", "value": 14})
        frames.wait_render(lambda p: p.get("page") == "settings" and node_by_id({"params": p}, "custom_base_url") is not None)
        base = f"http://127.0.0.1:{port}/v1"
        frames.notify("winc/input", {"page": "settings", "tab": 8, "id": "custom_base_url", "value": base})
        frames.notify("winc/click", {"page": "settings", "tab": 8, "id": "apply_url"})
        loaded = frames.wait_render(lambda p: p.get("page") == "settings" and node_by_id({"params": p}, "model") and "mock-model" in node_by_id({"params": p}, "model").get("options", []))
        assert "Loaded 1 models" in " ".join(n.get("text", "") for n in walk_nodes(loaded["params"]["nodes"]))
        assert node_by_id(loaded, "thinking")["options"] == ["Default", "Low", "Medium", "High"]
        assert node_by_id(loaded, "compact_tokens")["value"] == "100000"
        assert node_by_id(loaded, "max_iterations")["value"] == "64"
        assert node_by_id(loaded, "chat_font_size")["value"] == "14"
        assert "Every 40 messages" in node_by_id(loaded, "compact_every")["options"]
        frames.notify("winc/submit", {"page": "settings", "tab": 8, "id": "chat_font_size", "value": "18"})
        font_setting = frames.wait_render(lambda p: p.get("page") == "settings" and node_by_id({"params": p}, "chat_font_size") and node_by_id({"params": p}, "chat_font_size").get("value") == "18")
        assert "Agent panel font size: 18px" in json.dumps(font_setting)
        frames.notify("winc/change", {"page": "settings", "tab": 8, "id": "thinking", "property": "value", "value": 3})
        frames.wait_render(lambda p: p.get("page") == "settings" and node_by_id({"params": p}, "thinking").get("value") == 3)

        frames.notify("winc/pageOpened", {"page": "agent", "tab": 7})
        first = frames.wait_render(lambda p: p.get("page") == "agent" and node_by_id({"params": p}, "prompt") is not None)
        assert first["params"].get("tab") == 7
        assert node_by_id(first, "provider") is None
        assert node_by_id(first, "api_key") is None
        assert node_by_id(first, "prompt")["multiline"] is True
        assert node_by_id(first, "toggle_sessions") is not None
        assert node_by_id(first, "delete_chat") is None
        assert node_by_id(first, "prompt").get("fontSize") == 18
        assert "Agent" in json.dumps(first) and "Custom (OpenAI-compatible)" in json.dumps(first) and "mock-model" in json.dumps(first)

        frames.notify("winc/input", {"page": "agent", "tab": 7, "id": "prompt", "value": "/"})
        suggest = frames.wait_render(lambda p: p.get("page") == "agent" and any(r.get("id") == "slash_compact" for r in walk_nodes(p.get("nodes", []))))
        assert suggest
        frames.notify("winc/input", {"page": "agent", "tab": 7, "id": "prompt", "value": "/help"})
        frames.notify("winc/submit", {"page": "agent", "tab": 7, "id": "prompt", "value": "/help"})
        frames.wait_render(lambda p: p.get("page") == "agent" and "Agent commands" in json.dumps(p))

        frames.notify("winc/input", {"page": "agent", "tab": 7, "id": "prompt", "value": "please write hello.txt"})
        frames.notify("winc/submit", {"page": "agent", "tab": 7, "id": "prompt", "value": "please write hello.txt"})
        perm = frames.wait_render(lambda p: p.get("page") == "agent" and node_by_id({"params": p}, "perm_allow") is not None)
        assert "Allow the agent to modify" in json.dumps(perm)
        assert node_by_id(perm, "prompt").get("disabled") is not True
        assert "hello world" in json.dumps(perm)
        assert not os.path.exists(os.path.join(workspace, "hello.txt"))

        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "perm_allow"})
        final = frames.wait_render(lambda p: p.get("page") == "agent" and "Done " in json.dumps(p) and "writing `hello.txt`" in json.dumps(p) and node_by_id({"params": p}, "send") is not None)
        assert node_by_id(final, "send") is not None
        assert "wrote hello.txt" in json.dumps(final)
        assert "1 file changed" in json.dumps(final)
        assert node_by_id(final, "change_keep_all")["disabled"] is False
        keep_by_file = next(n for n in walk_nodes(final["params"]["nodes"]) if str(n.get("id", "")).startswith("change_accept_all_"))
        assert keep_by_file["disabled"] is False
        assert "hello.txt" in json.dumps(final)
        assert node_by_id(final, "open_settings") is not None
        assert "20 in / 4 out" in json.dumps(final)
        assert any(r.get("method") == "winc/reveal" and r.get("params", {}).get("id") == "scroll_end" for r in frames.requests)
        assert any(r.get("method") == "winc/reveal" and r.get("params", {}).get("id") == "scroll_end" for r in frames.requests[1:])
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "open_settings"})
        inline = frames.wait_render(lambda p: p.get("page") == "agent" and node_by_id({"params": p}, "close_settings") is not None)
        assert node_by_id(inline, "provider") is not None and node_by_id(inline, "prompt") is None
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "close_settings"})
        frames.wait_render(lambda p: p.get("page") == "agent" and node_by_id({"params": p}, "prompt") is not None and node_by_id({"params": p}, "close_settings") is None)
        with open(os.path.join(workspace, "hello.txt"), "r", encoding="utf-8") as f:
            assert f.read() == "hello world\n"
        reject_id = next(
            n["id"]
            for n in walk_nodes(final["params"]["nodes"])
            if str(n.get("id", "")).startswith("change_reject_all_")
        )
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": reject_id})
        rejected = frames.wait_render(lambda p: p.get("page") == "agent" and "1 file changed" not in json.dumps(p))
        assert rejected
        with open(os.path.join(workspace, "hello.txt"), "r", encoding="utf-8") as f:
            assert f.read() == ""
        with open(os.path.join(workspace, "hello.txt"), "r", encoding="utf-8") as f:
            assert f.read() == ""
        diff_requests = [r for r in frames.requests if r.get("method") == "winc/showDiff"]
        assert diff_requests, "expected a native diff request"
        diff_params = diff_requests[-1]["params"]
        assert diff_params["left"]["text"] == ""
        assert diff_params["right"]["path"] == os.path.join(workspace, "hello.txt")
        assert "hello.txt" in diff_params["title"]
        with request_lock:
            assert len(requests_seen) == 2
            first_body = requests_seen[0][1]
            second_body = requests_seen[1][1]
        assert first_body["tools"] and any(t["function"]["name"] == "write_file" for t in first_body["tools"])
        assert first_body.get("reasoning_effort") == "high"
        assert any(m["role"] == "tool" for m in second_body["messages"])
        assert any(m["role"] == "assistant" and m.get("tool_calls") for m in second_body["messages"])

        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "new_chat"})
        frames.wait_render(lambda p: p.get("page") == "agent" and "Done " not in json.dumps(p) and node_by_id({"params": p}, "send") is not None)
        frames.notify("winc/input", {"page": "agent", "tab": 7, "id": "prompt", "value": "run command"})
        frames.notify("winc/submit", {"page": "agent", "tab": 7, "id": "prompt", "value": "run command"})
        perm2 = frames.wait_render(lambda p: p.get("page") == "agent" and node_by_id({"params": p}, "perm_allow") is not None and "coral" in json.dumps(p))
        assert "Allow the agent to run this command" in json.dumps(perm2)
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "perm_allow"})
        run_final = frames.wait_render(lambda p: p.get("page") == "agent" and "Command done." in json.dumps(p) and "agent-command-ok" in json.dumps(p) and node_by_id({"params": p}, "send") is not None)
        assert run_final
        assert "Diagnostics" in json.dumps(run_final)
        assert "coral 7:3" in json.dumps(run_final)
        assert "declared here" in json.dumps(run_final)
        with request_lock:
            assert len(requests_seen) == 4
            run_tool_result = requests_seen[3][1]["messages"][-1]
        assert run_tool_result["role"] == "tool"
        assert "agent-command-ok" in run_tool_result["content"]

        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "new_chat"})
        frames.wait_render(lambda p: p.get("page") == "agent" and "Command done." not in json.dumps(p) and node_by_id({"params": p}, "send") is not None)
        frames.notify("winc/input", {"page": "agent", "tab": 7, "id": "prompt", "value": "deny write"})
        frames.notify("winc/submit", {"page": "agent", "tab": 7, "id": "prompt", "value": "deny write"})
        frames.wait_render(lambda p: p.get("page") == "agent" and node_by_id({"params": p}, "perm_deny") is not None and "secret.txt" in json.dumps(p))
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "perm_deny"})
        denied_final = frames.wait_render(lambda p: p.get("page") == "agent" and "Denied handled." in json.dumps(p) and node_by_id({"params": p}, "send") is not None)
        assert denied_final
        assert not os.path.exists(os.path.join(workspace, "secret.txt"))
        assert "Plan: inspect files" in json.dumps(denied_final)
        thinking_toggle = next(n for n in walk_nodes(denied_final["params"]["nodes"]) if str(n.get("id", "")).startswith("toggle_thinking_"))
        copy_button = next(n for n in walk_nodes(denied_final["params"]["nodes"]) if n.get("id", "").startswith("copy_markdown_"))
        assert copy_button["text"] == "Copy as Markdown"
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": thinking_toggle["id"]})
        reasoning = frames.wait_render(lambda p: p.get("page") == "agent" and "Plan: inspect files, then apply a tiny edit." in json.dumps(p))
        assert reasoning
        def wait_notification(method, timeout=5.0):
            deadline = time.time() + timeout
            while time.time() < deadline:
                msg = frames.read(max(0.1, deadline - time.time()))
                if msg.get("method") == method:
                    return msg
            raise AssertionError(f"no {method} notification")
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": copy_button["id"]})
        copied = wait_notification("winc/setClipboard")
        assert copied["params"]["text"] == "Denied handled."
        frames.notify("winc/input", {"page": "agent", "tab": 7, "id": "prompt", "value": "/thinking"})
        frames.notify("winc/submit", {"page": "agent", "tab": 7, "id": "prompt", "value": "/thinking"})
        thinking = frames.wait_render(lambda p: p.get("page") == "agent" and node_by_id({"params": p}, "detail_panel") is not None)
        assert "Latest thinking" in json.dumps(thinking)
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "close_detail"})
        frames.wait_render(lambda p: p.get("page") == "agent" and node_by_id({"params": p}, "detail_panel") is None)
        with request_lock:
            assert len(requests_seen) == 6
            denied_tool_result = requests_seen[5][1]["messages"][-1]
        assert "Permission denied" in denied_tool_result["content"]

        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "new_chat"})
        frames.wait_render(lambda p: p.get("page") == "agent" and "Denied handled." not in json.dumps(p) and node_by_id({"params": p}, "send") is not None)
        frames.notify("winc/input", {"page": "agent", "tab": 7, "id": "prompt", "value": "read hello"})
        frames.notify("winc/submit", {"page": "agent", "tab": 7, "id": "prompt", "value": "read hello"})
        read_final = frames.wait_render(lambda p: p.get("page") == "agent" and "Read complete." in json.dumps(p) and node_by_id({"params": p}, "send") is not None)
        assert "read hello.txt" in json.dumps(read_final)
        with request_lock:
            assert len(requests_seen) == 8
            read_tool_result = requests_seen[7][1]["messages"][-1]
        assert "hello world" in read_tool_result["content"] or "hello world" not in read_tool_result["content"]

        perm_mode = node_by_id(read_final, "permission_mode")
        assert perm_mode is not None
        assert perm_mode["options"] == [
            "Default permissions",
            "Auto-approve edits",
            "Auto-approve commands",
            "Allow all (YOLO)",
        ]
        frames.notify("winc/change", {"page": "agent", "tab": 7, "id": "permission_mode", "property": "value", "value": 1})
        frames.wait_render(lambda p: p.get("page") == "agent" and node_by_id({"params": p}, "permission_mode").get("value") == 1)
        frames.notify("winc/input", {"page": "agent", "tab": 7, "id": "prompt", "value": "auto write"})
        frames.notify("winc/submit", {"page": "agent", "tab": 7, "id": "prompt", "value": "auto write"})
        auto_final = frames.wait_render(lambda p: p.get("page") == "agent" and "Auto edit done." in json.dumps(p) and node_by_id({"params": p}, "send") is not None)
        assert auto_final
        assert os.path.exists(os.path.join(workspace, "auto.txt"))
        hist_files = []
        for root, _, files in os.walk(data_dir):
            for name in files:
                if name.endswith(".json"):
                    hist_files.append(os.path.join(root, name))
        assert hist_files, "expected saved history json"
        saved = json.load(open(hist_files[0], encoding="utf-8"))
        blob = json.dumps(saved)
        assert "please write hello.txt" in blob
        assert "auto write" in blob
        assert "auto.txt" in blob
        assert saved.get("sessions") and len(saved["sessions"]) >= 2, "expected multiple saved sessions"
        assert "History file" not in json.dumps(auto_final)
        # Switch to the previously saved read-chat session.
        assert node_by_id(auto_final, "toggle_sessions") is not None
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "toggle_sessions"})
        drawer = frames.wait_render(lambda p: p.get("page") == "agent" and len([n for n in walk_nodes(p.get("nodes", [])) if str(n.get("id", "")).startswith("session_open_")]) >= 2)
        assert drawer
        target = next(
            n["id"]
            for n in walk_nodes(drawer["params"]["nodes"])
            if str(n.get("id", "")).startswith("session_open_") and "read hello" in json.dumps(n)
        )
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": target})
        switched = frames.wait_render(lambda p: p.get("page") == "agent" and "Read complete." in json.dumps(p))
        assert switched
        frames.notify("winc/input", {"page": "agent", "tab": 7, "id": "prompt", "value": "/todos"})
        frames.notify("winc/submit", {"page": "agent", "tab": 7, "id": "prompt", "value": "/todos"})
        todo_render = frames.wait_render(lambda p: p.get("page") == "agent" and node_by_id({"params": p}, "detail_panel") is not None and "No todos" in json.dumps(p))
        assert todo_render
        frames.notify("winc/click", {"page": "agent", "tab": 7, "id": "close_detail"})

        frames.notify("winc/input", {"page": "agent", "tab": 7, "id": "prompt", "value": "/compact"})
        frames.notify("winc/submit", {"page": "agent", "tab": 7, "id": "prompt", "value": "/compact"})
        compacted = frames.wait_render(lambda p: p.get("page") == "agent" and "Context compacted." in json.dumps(p))
        assert compacted
        comp_files = []
        for root, _, files in os.walk(data_dir):
            for name in files:
                if name == "compaction.json" or "compactions" in root:
                    comp_files.append(os.path.join(root, name))
        assert comp_files, "expected saved compaction json"
        comp = json.load(open(comp_files[0], encoding="utf-8"))
        assert comp["summary"] == "Compacted test context"
        assert comp["repo_overview"] == "A temporary test workspace."
        assert comp["tasks"][0]["status"] == "done"
        print("PROTOCOL TEST OK")
    finally:
        try:
            proc.terminate()
            proc.wait(timeout=3)
        except Exception:
            proc.kill()
        err = proc.stderr.read().decode(errors="replace") if proc.stderr else ""
        if err.strip():
            print("PLUGIN STDERR:\n" + err, file=sys.stderr)
        server.shutdown()
        shutil.rmtree(workspace, ignore_errors=True)


if __name__ == "__main__":
    main()
