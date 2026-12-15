#!/usr/bin/env python3
"""macOS end-to-end smoke test of the MCP tools, in background mode.

Opens a local test form in Safari *in the background* (open -g) and drives
it through the MCP tools the way an agent would, while the user keeps
working: element indices come from get_app_state, never hard-coded. Every
step asserts what the page shows afterwards, read back through the tree, and
that the driven app never became the frontmost app. Then it drives
Calculator by a button click and keys. Exit status 0 means all steps passed.

Usage: scripts/macos_smoke.py [--sock PATH | --bin PATH]
  --sock  the LaunchAgent socket (default ~/.local/state/computer-use-mac/mcp.sock)
  --bin   run this binary's `mcp` over stdio instead
"""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import time

FORM = """<!doctype html><html><head><meta charset="utf-8"><title>Teste CUL</title></head><body>
<h1>Formulário de teste</h1>
<form onsubmit="document.getElementById('out').textContent='enviado: '+document.getElementById('nome').value+' / '+document.getElementById('obs').value+' / '+document.getElementById('aceito').checked+' / eventos '+(window.ev||0); return false;">
<label>Nome <input id="nome" oninput="window.ev=(window.ev||0)+1"></label><br>
<label>Observação <textarea id="obs"></textarea></label><br>
<label><input type="checkbox" id="aceito"> Aceito os termos</label><br>
<button type="submit">Enviar</button>
</form><p id="out">nada enviado</p>
<div style="height:2000px"></div><p>Fim da página</p>
</body></html>"""

parser = argparse.ArgumentParser()
parser.add_argument("--sock", default=os.path.expanduser("~/.local/state/computer-use-mac/mcp.sock"))
parser.add_argument("--bin", help="run BIN mcp over stdio instead of the socket")
opts = parser.parse_args()

# A fixed path, so Safari reuses its tab instead of opening one per run.
page = os.path.join(tempfile.gettempdir(), "cul-smoke", "form.html")
os.makedirs(os.path.dirname(page), exist_ok=True)
open(page, "w").write(FORM)
subprocess.run(["open", "-g", "-a", "Safari", page], check=True)
time.sleep(3)
driven_pid = subprocess.run(["pgrep", "-x", "Safari"], capture_output=True, text=True).stdout.split()[0]


def frontmost_pid():
    script = 'tell application "System Events" to get unix id of first process whose frontmost is true'
    return subprocess.run(["osascript", "-e", script], capture_output=True, text=True).stdout.strip()


command = [opts.bin, "mcp"] if opts.bin else ["nc", "-U", opts.sock]
proc = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
next_id = 0


def rpc(method, params=None, notify=False):
    global next_id
    message = {"jsonrpc": "2.0", "method": method}
    if params is not None:
        message["params"] = params
    if not notify:
        next_id += 1
        message["id"] = next_id
    proc.stdin.write(json.dumps(message) + "\n")
    proc.stdin.flush()
    if notify:
        return None
    for line in proc.stdout:
        reply = json.loads(line)
        if reply.get("id") == next_id:
            return reply
    raise SystemExit("server closed the connection")


def call(tool, args=None):
    reply = rpc("tools/call", {"name": tool, "arguments": args or {}})
    if "error" in reply:
        return json.dumps(reply["error"]), True
    result = reply["result"]
    text = "\n".join(block.get("text", "") for block in result["content"] if block["type"] == "text")
    return text, bool(result.get("isError"))


def state(app, **extra):
    text, error = call("get_app_state", {"app_name_or_bundle_identifier": app, "include_screenshot": False, **extra})
    return (json.loads(text) if not error else {"message": text}), text


rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "smoke", "version": "0"}})
rpc("notifications/initialized", notify=True)

failures = []


def check(name, condition, detail):
    if frontmost_pid() == driven_pid:
        condition = False
        detail = f"the driven app (pid {driven_pid}) became the frontmost app: background mode broken\n" + detail
    print(("PASS " if condition else "FAIL ") + name)
    if not condition:
        failures.append(name)
        print("  " + detail.replace("\n", "\n  ")[:1500])


def node(tree, role, name):
    for item in tree.get("accessibility_tree", []):
        if item.get("role") == role and (item.get("name") or "").strip() == name:
            return item
    raise SystemExit(f"no {role} {name!r} in:\n{json.dumps(tree)[:3000]}")


def texts(tree):
    return [item.get("name") or "" for item in tree.get("accessibility_tree", [])]


# Safety first, before any target exists: input must never fall back to the
# user's frontmost app, and an unknown app name must not either.
text, error = call("type_text", {"text": "x"})
check("type_text without a target app is refused", error and "no target app" in text, text)
_, text = state("NoSuchApp-cul-smoke")
check("an unknown app name is an error, not the frontmost app", "no running app matches" in text, text)

# Safari may still be loading the page: wait for the form to show up.
for _ in range(20):
    tree, text = state("Safari")
    if "Aceito os termos" in texts(tree):
        break
    time.sleep(0.5)
check("get_app_state reads the background page with a snapshot_id", bool(tree.get("snapshot_id")) and tree.get("backend") == "macos-ax", text[:800])
snapshot = tree["snapshot_id"]
nome = node(tree, "entry", "Nome")["index"]
obs = node(tree, "entry", "Observação")["index"]
aceito = node(tree, "check box", "Aceito os termos")["index"]
enviar = node(tree, "push button", "Enviar")["index"]
document = node(tree, "document web", "Teste CUL")["index"]

text, error = call("type_text", {"element_index": nome, "snapshot_id": snapshot, "text": "José Ação"})
check("type_text into a named field, in the background, verified", not error and '"ok":true' in text, text)

text, error = call("click", {"element_index": aceito, "snapshot_id": snapshot})
check("click by element_index toggles the checkbox", not error, text)

text, error = call("type_text", {"element_index": obs, "snapshot_id": snapshot, "text": "linha ✓ ünïcode"})
check("type_text enters Unicode without the clipboard", not error and '"ok":true' in text, text)

text, error = call("click", {"element_index": enviar, "snapshot_id": snapshot})
tree, _ = state("Safari")
expected = "enviado: José Ação / linha ✓ ünïcode / true / eventos "
sent = next((name for name in texts(tree) if name.startswith("enviado:")), "")
check("submit shows every value", not error and sent.startswith(expected), text + "\n" + sent)
events = re.search(r"eventos (\d+)", sent)
check("the page saw typing (input events), not a silent value write", bool(events) and int(events.group(1)) > 0, sent)

document = node(tree, "document web", "Teste CUL")["index"]
text, error = call("scroll", {"element_index": document, "snapshot_id": tree["snapshot_id"], "direction": "down", "pages": 5})
check("scroll the page by element", not error, text)

text, error = call("press_key", {"key": "Cmd+Up", "pid": int(driven_pid)})
check("press_key chord to the target app", not error, text)

text, error = call("type_text", {"text": "", "delivery": "background", "pid": int(driven_pid)})
check("delivery=background without an element takes the normal (background) route", "retry_to_continue" not in text, text)

# The far corner of the desktop: never a Safari element.
text, error = call("click", {"x": 1, "y": 1})
check("a click on nothing of the target app is refused, not sent elsewhere", error, text)

text, error = call("screenshot", {"format": "jpeg", "max_width": 800})
check("screenshot caption carries the coordinate space", not error and '"coordinate_width"' in text, text[:800])

tree, text = state("Safari", include_screenshot=True, max_width=600)
check("get_app_state with a screenshot", tree.get("screenshot") is not None, text[:800])

text, error = call("list_windows")
windows = json.loads(text).get("windows", []) if not error else []
safari_window = next((w for w in windows if str(w.get("pid")) == driven_pid), None)
check("list_windows lists the Safari window", safari_window is not None, text[:800])
if safari_window:
    text, error = call("activate_window", {"window_id": safari_window["window_id"]})
    check("activate_window selects the window without raising it", not error, text)

# A native app, opened in the background, driven by a click and by keys
# sent to its process.
text, error = call("app", {"mode": "launch", "name": "Calculator"})
check("app launch opens Calculator in the background", not error and '"ok":true' in text, text)
calc = subprocess.run(["pgrep", "-x", "Calculator"], capture_output=True, text=True).stdout.split()
driven_pid = calc[0] if calc else driven_pid
state("Calculator")
call("press_key", {"key": "Escape", "pid": int(driven_pid)})
text, error = call("click", {"role": "push button", "name": "4"})
check("click a native button by role and name", not error, text)
text, error = call("type_text", {"text": "+5=", "pid": int(driven_pid)})
tree, _ = state("Calculator")
check("keys reach the background native app (4+5=9)", any(re.fullmatch(r"\W*9\W*", name) for name in texts(tree)), text + "\n" + str(texts(tree))[:800])
text, error = call("app", {"mode": "resize", "name": "Calculator", "x": 120, "y": 140})
check("app resize moves the window", not error and '"ok":true' in text, text)

proc.stdin.close()
print(f"\n{len(failures)} failed" if failures else "\nall passed")
sys.exit(1 if failures else 0)
