"""Offline WebUI acceptance on two RA replicas. Requires chat_stack.py's
dependencies, a built LOOM_TEST_BIN and Playwright (see chat_live.cjs).
No external model is needed or contacted.
"""
import argparse
from contextlib import ExitStack
from datetime import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import tempfile
import threading
from urllib.error import HTTPError

import psycopg
from psycopg import sql

from chat_stack import bootstrap, eventually
from harness import Instance, ROOT


DELEGATE = "请你私聊「小红」，确认回归测试结果。"
PRIVATE_REQUEST = "小红，请私下检查变更 42。"
PRIVATE_REPLY = "变更 42 已通过，详情只留在私聊。"
INCOMING = "请你私聊「小明」，提醒他留好回滚镜像。"
INCOMING_NOTE = "小明，记得保留回滚镜像。"
NATIVE = "原生单聊委托：请你再私聊小明一次，提醒他留好回滚镜像。"


def tool(name, **args):
    return {"role": "assistant", "content": "", "tool_calls": [
        {"id": "call_" + secrets.token_hex(8), "type": "function", "index": 0,
         "function": {"name": name, "arguments": json.dumps(args)}}]}


def answer(messages, available):
    text = next(m["content"] for m in reversed(messages) if m["role"] == "user")
    if "Private main Matter" in messages[0]["content"]:
        return {"role": "assistant", "content": "没有待办。"}
    recipient = "小明" if INCOMING in text or NATIVE in text else "小红"
    if messages[-1]["role"] == "tool":
        reply = messages[-1]
        name = next(call["function"]["name"] for m in reversed(messages)
                    for call in m.get("tool_calls") or [] if call["id"] == reply["tool_call_id"])
        if name == "search_tools":
            assert "chat_list_contacts" in available
            return tool("chat_list_contacts", query=recipient)
        if name == "chat_list_contacts":
            contact, = json.loads(reply["content"])["contacts"]
            assert contact["name"] == recipient
            return tool("chat_send_message", to=contact["actor"],
                        content=PRIVATE_REQUEST if recipient == "小红" else INCOMING_NOTE)
        assert name == "chat_send_message"
        return {"role": "assistant", "content": "已发送。"}
    if NATIVE in text:
        if "chat_list_contacts" in available:
            return tool("chat_list_contacts", query=recipient)
        return tool("search_tools", query="chat_list_contacts")
    # Read the actual delivery, never fetch participants out of band.
    for i, ch in enumerate(text):
        if ch != "{":
            continue
        try:
            data, _ = json.JSONDecoder().raw_decode(text[i:])
        except ValueError:
            continue
        if isinstance(data, dict) and {"scope_id", "members", "self", "trigger"} <= data.keys():
            break
    else:
        raise AssertionError("missing Chat context")
    actors = {m.get("name"): m["actor"] for m in data["members"]}
    trigger = next(m for m in data["messages"] if m["message_id"] == data["trigger"])
    if trigger["content"] in (DELEGATE, INCOMING):
        # The other Agent isn't in this DM. Its address must be discovered.
        sender = "小明" if trigger["content"] == DELEGATE else "小夏"
        assert len(actors) == 2 and data["self"] == actors[sender] and recipient not in actors
        if "chat_list_contacts" in available:
            return tool("chat_list_contacts", query=recipient)
        return tool("search_tools", query="chat_list_contacts")
    if trigger["content"] == INCOMING_NOTE:
        assert trigger["author"] == actors["小夏"] and data["self"] == actors["小明"]
        return {"role": "assistant", "content": "已收到，不再回复。"}
    if trigger["content"] in (PRIVATE_REQUEST, PRIVATE_REPLY):
        assert set(actors) == {"小明", "小红"}
        if trigger["content"] == PRIVATE_REQUEST:
            assert data["self"] == actors["小红"] and trigger["author"] == actors["小明"]
            return tool("chat_send_message", reply_to=trigger["message_id"], content=PRIVATE_REPLY)
        assert data["self"] == actors["小明"] and trigger["author"] == actors["小红"]
        return {"role": "assistant", "content": "已核对，结束私聊。"}
    args = {"scope_id": data["scope_id"]}
    if data["self"] == actors["小明"]:
        args.update(content="重启后按消息 ID 去重。请小红补充一个反例。", mentions=[actors["小红"]])
    else:
        assert data["self"] == actors["小红"]
        args.update(content="反例是写入完成后、确认之前发生重启。")
    return tool("chat_send_message", **args)


class Model(BaseHTTPRequestHandler):
    def do_POST(self):
        assert self.path.endswith("/chat/completions")
        assert self.headers["Authorization"] == "Bearer " + self.server.token
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        available = {t["function"]["name"] for t in body["tools"]}
        assert "chat_send_message" in available
        msg = answer(body["messages"], available)
        stream = body.get("stream")
        data = json.dumps({"choices": [{"index": 0, "delta" if stream else "message": msg,
                                        "finish_reason": "tool_calls" if "tool_calls" in msg else "stop"}]})
        raw = (f"data: {data}\n\ndata: [DONE]\n\n" if stream else data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream" if stream else "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


def exercise(stack, root, cfg):
    token = secrets.token_hex(24)
    personal = secrets.token_hex(24)
    reader = secrets.token_hex(24)
    other_admin = secrets.token_hex(24)
    server = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Model))
    server.token = secrets.token_hex(24)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    stack.callback(server.shutdown)
    # A delegated user has independent Chat DMs. The personal owner uses
    # RA's native conversation (covered in chat_matter_live.py).
    auth = {token: {"owner": "tester", "admin": True, "approve": True, "subject": "member"},
            personal: {"owner": "tester", "admin": True},
            reader: {"owner": "tester", "subject": "member"},
            other_admin: {"owner": "tester", "admin": True, "subject": "outside"}}
    env = dict(LOOM_AUTH_JSON=json.dumps(auth),
               # The browser creates the test Agents itself.
               LOOM_ALLOWED_BUILTINS_JSON=json.dumps({"tester": ["remote_agent.dispatch"]}),
               LOOM_NAMESPACE=cfg["realm"], LOOM_DATABASE_URL=cfg["database_url"], LOOM_EVENT_BUS="redis",
               LOOM_REDIS_URL=cfg["redis_url"], LOOM_REDIS_STREAM=cfg["redis_stream"],
               LOOM_CHAT_JSON=json.dumps({k: cfg[k] for k in ("url", "instance_ref", "issuer", "channel",
                                                              "app", "owners", "token_env")}),
               CHAT_LAB_PROVIDER=server.token, LOOM_MAX_ROUNDS="5", LOOM_WORKERS="3",
               LOOM_MODEL_ROUTES=json.dumps({"test": {"model": "test", "api_key_env": "CHAT_LAB_PROVIDER",
                   "base_url": f"http://127.0.0.1:{server.server_port}"}}))
    env[cfg["token_env"]] = cfg["credential"]

    def replica(name):
        ra = stack.enter_context(Instance(env=env, home=root/name, start=False))
        ra.env = {k: v for k, v in ra.env.items() if not k.startswith("LOOM_") or k in env or k in ("LOOM_BIND", "LOOM_HOME")}
        return ra.start()

    alpha = replica("alpha")
    conn = stack.enter_context(psycopg.connect(cfg["database_url"], autocommit=True))
    schema, = conn.execute("SELECT schemaname FROM pg_tables WHERE tablename='chat_reader'").fetchone()
    conn.execute(sql.SQL("SET search_path TO {}").format(sql.Identifier(schema)))

    def leader():
        row = conn.execute("SELECT worker FROM chat_reader").fetchone()
        return row and row[0]

    first = eventually(leader)
    beta = replica("beta")
    browser_env = {k: v for k, v in os.environ.items() if not k.startswith(("CHAT_LAB_", "LOOM_"))
                   or k in ("LOOM_BROWSER_EXECUTABLE", "LOOM_PLAYWRIGHT_MODULE", "CHAT_LAB_SCREENSHOT")}
    subprocess.run(["node", Path(__file__).with_name("chat_live.cjs")], check=True, timeout=140,
                   env=dict(browser_env, CHAT_LAB_URL=alpha.base, CHAT_LAB_TOKEN=token))
    state = beta.api("GET", "chat", token=token)
    assert not any(a["native_direct"] for a in state["agents"])
    people = {a["name"]: a["actor"] for a in state["agents"] if a["name"] in ("小明", "小红")}
    scope = state["scopes"][0]["scope_id"]
    targets = {a["subject"] for a in people.values()}

    def cursor(position):
        def advanced():
            records = {s: json.loads(v) for s, v in conn.execute(
                "SELECT subject,state FROM chat_routes WHERE scope=%s", (scope,))}
            if set(records) == targets and all(r["seen"] == position for r in records.values()):
                return records
        return eventually(advanced)

    def action(name, scope_id=scope, *, bearer=token, **args):
        if scope_id is not None:
            args["scope_id"] = scope_id
        return beta.api("POST", "chat", {"action": name, "arguments": args}, token=bearer)

    start = cursor(3)
    assert len({r["session"] for r in start.values()}) == 2
    initial = action("read_history")["messages"]
    assert [m["author"] for m in initial] == [state["me"], people["小明"], people["小红"]]
    assert initial[0]["mentions"] == [people["小明"]] and initial[1]["mentions"] == [people["小红"]]
    action("send_message", content="普通群消息，无需回复。")
    silent = cursor(4)
    assert all(silent[s]["delivery"] == start[s]["delivery"] for s in targets)
    assert leader() == first
    alpha.stop()
    again = dict(content="请再总结一次。", mentions=[people["小明"]], idempotency_key="replay")
    receipt = action("send_message", **again)
    assert receipt == action("send_message", **again) and receipt["position"] == 5
    eventually(lambda: leader() not in (None, first))
    end = cursor(7)
    assert all(end[s]["session"] == start[s]["session"] and end[s]["delivery"] != start[s]["delivery"]
               for s in targets)
    history = action("read_history")["messages"]
    assert len(history) == 7 and [m["author"] for m in history[4:]] == [m["author"] for m in initial]
    print("PASS: WebUI, two Agents, silence, failover, retry deduplication and Session reuse.")

    subprocess.run(["node", Path(__file__).with_name("chat_live.cjs"), "--handoff"], check=True, timeout=140,
                   env=dict(browser_env, CHAT_LAB_URL=beta.base, CHAT_LAB_TOKEN=token))
    dm, = [s["scope_id"] for s in beta.api("GET", "chat", token=token)["scopes"] if s["kind"] == "dm"]

    def replied():
        rows = [(sid, subject, json.loads(doc)) for sid, subject, doc in conn.execute(
            "SELECT scope, subject, state FROM chat_routes WHERE scope NOT IN (%s,%s) ORDER BY subject",
            (scope, dm))]
        if len(rows) == 2 and all(r["seen"] == 2 and r["session"] for _, _, r in rows):
            return rows

    private = eventually(replied, timeout=50)
    private_scopes = {sid for sid, _, _ in private}
    assert len(private_scopes) == 1 and {s for _, s, _ in private} == targets
    peer_scope, = private_scopes
    # Two group members, two DM peers and the user-facing DM must have
    # distinct, explicitly marked private Sessions.
    rows = conn.execute("SELECT state FROM chat_routes").fetchall()
    routes = {json.loads(doc)["session"] for doc, in rows}
    assert len(rows) == len(routes) == 5 and None not in routes
    sessions = beta.api("GET", "sessions?include=preview", token=token)
    assert {s["id"] for s in sessions if s.get("chat_route")} == routes
    assert all("first_user_preview" not in s for s in sessions if s["id"] in routes)
    visible = {s["scope_id"]: s for s in beta.api("GET", "chat", token=token)["scopes"]}
    assert set(visible) == {scope, dm}
    assert visible[dm]["last_position"] == 1 and visible[dm]["last_message"]["preview"] == DELEGATE
    assert visible[scope]["last_message"]["message_id"] == history[-1]["message_id"]
    assert action("read_history")["messages"] == history
    assert [m["content"] for m in action("read_history", scope_id=dm)["messages"]] == [DELEGATE]
    try:
        action("read_history", scope_id=peer_scope)
    except HTTPError as exc:
        assert exc.code in (403, 404, 502)
    else:
        raise AssertionError("human account read the two Agents' private conversation")

    # The originating conversation has a receipt only, never a copy of the peer DM.
    page = action("read_history", dm, after=0, limit=50, activity_from=1)
    contact, = page["contacts"]
    assert contact["from"] == people["小明"] and contact["to"] == people["小红"]
    assert contact["source_position"] == page["messages"][0]["position"] == 1
    assert datetime.fromisoformat(contact["created_at"].replace("Z", "+00:00")).tzinfo
    assert PRIVATE_REQUEST not in json.dumps(page, ensure_ascii=False)
    assert PRIVATE_REPLY not in json.dumps(page, ensure_ascii=False)
    assert not action("read_history", scope, after=0, limit=50, activity_from=1).get("contacts")

    # Open via the owner-only receipt, verify the actual message position and both authors.
    path = [contact["id"]]
    window = action("inspect_contact", dm, path=path)
    assert window["from"] == people["小明"] and window["to"] == people["小红"]
    assert window["anchor_position"] == window["messages"][0]["position"] == 1
    assert [(m["author"], m["content"]) for m in window["messages"]] == [
        (people["小明"], PRIVATE_REQUEST), (people["小红"], PRIVATE_REPLY)]
    assert not window["has_more"] and not window.get("contacts")
    second = action("inspect_contact", dm, path=path, after=1, limit=1)
    assert second["messages"] == window["messages"][1:] and second["anchor_position"] == 1
    assert not action("inspect_contact", dm, path=path, after=2)["messages"]
    assert beta.api("GET", "chat", token=token)["can_inspect"]
    assert not beta.api("GET", "chat", token=reader)["can_inspect"]

    # A title link represents the pair, not the sender of the last message.
    # Here 小红 replied last and the original receipt is on 小明's side only.
    def check_peers(root_dm, current, peer):
        directory = action("contact_peers", root_dm)
        entry, = directory["peers"]
        assert set(entry) == {"id", "from", "to", "created_at"}
        assert entry["id"] == peer_scope
        assert (entry["from"], entry["to"]) == (people[current], people[peer])
        assert entry["created_at"] == window["messages"][-1]["created_at"]
        assert PRIVATE_REQUEST not in json.dumps(directory, ensure_ascii=False)
        assert PRIVATE_REPLY not in json.dumps(directory, ensure_ascii=False)
        latest = action("inspect_contact", root_dm, peer_scope=entry["id"], path=[])
        assert (latest["from"], latest["to"]) == (entry["from"], entry["to"])
        assert latest["messages"] == window["messages"] and not latest["has_more"]
        assert latest["anchor_position"] == latest["messages"][-1]["position"] == 2
        tail = action("inspect_contact", root_dm, peer_scope=entry["id"], path=[], limit=1)
        assert tail["messages"] == latest["messages"][-1:] and tail["anchor_position"] == 2

    check_peers(dm, "小明", "小红")

    # The reader has the same human binding but lacks admin rights. A different
    # admin under the same owner has no membership in the originating conversation.
    def denied(name, origin, bearer=token, **args):
        try:
            action(name, origin, bearer=bearer, **args)
        except HTTPError as exc:
            assert exc.code in (400, 403, 404, 502)
        else:
            raise AssertionError(f"{name} accepted an invalid source, path or viewer")

    assert action("read_history", dm, bearer=reader)["messages"] == page["messages"]
    for bearer, origin in ((reader, dm), (other_admin, dm), (token, scope)):
        denied("inspect_contact", origin, bearer, path=path)
        denied("contact_peers", origin, bearer)
        denied("inspect_contact", origin, bearer, peer_scope=peer_scope, path=[])
    for route in (["missing"], path + path, []):
        denied("inspect_contact", dm, path=route)
    for target in (dm, scope, "missing"):
        denied("inspect_contact", dm, peer_scope=target, path=[])
    assert {s["scope_id"] for s in beta.api("GET", "chat", token=token)["scopes"]} == {scope, dm}
    assert action("read_history", dm)["messages"] == page["messages"]
    assert replied() == private

    # An empty human DM with the other Agent should expose the same peer
    # history in the reverse orientation without requiring another receipt.
    reverse_dm = action("open_dm", scope_id=None, peer=people["小红"])["scope_id"]
    check_peers(reverse_dm, "小红", "小明")
    assert not action("read_history", reverse_dm)["messages"]
    assert replied() == private
    # A third Agent initiates a separate, one-way conversation. 小明 has
    # never sent to 小夏. The title should expose both contacts, the timeline
    # should still expose only the original send to 小红.
    beta.api("POST", "agents", {"id": "xia", "name": "小夏", "model": "test"}, token=token)
    xia, = [a["actor"] for a in beta.api("GET", "chat", token=token)["agents"] if a["name"] == "小夏"]
    other_dm = action("open_dm", scope_id=None, peer=xia)["scope_id"]
    assert not action("contact_peers", other_dm)["peers"]
    action("send_message", other_dm, content=INCOMING)

    def two_peers():
        entries = action("contact_peers", dm)["peers"]
        return entries if len(entries) == 2 else None

    new, old = eventually(two_peers, timeout=35)
    assert [new["to"], old["to"]] == [xia, people["小红"]]
    assert old["id"] == peer_scope and old["from"] == new["from"] == people["小明"]
    incoming = action("inspect_contact", dm, peer_scope=new["id"], path=[])
    message, = incoming["messages"]
    assert message["author"] == xia and message["content"] == INCOMING_NOTE
    denied("inspect_contact", reverse_dm, peer_scope=new["id"], path=[])
    assert action("read_history", dm, activity_from=1)["contacts"] == [contact]
    print("PASS: private delegation, three Agents, inbound and outbound peer DMs, anchor positions and isolation.")

    # The personal owner issues a fresh instruction in native RA. Its contact
    # opens at this send, not the preceding identical message in the same DM.
    owner_view = beta.api("GET", "chat", token=personal)
    assert not owner_view["scopes"] and all(a["native_direct"] for a in owner_view["agents"])
    sent = beta.api("POST", "agents/xia/work", {"content": NATIVE}, token=personal, key="native")
    query = dict(agent_id="xia", source_message_ids=[sent["event_id"]])
    native, = eventually(lambda: action("contact_peers", None, bearer=personal, **query)["contacts"], timeout=30)
    assert native["source_message_id"] == sent["event_id"]
    assert native["from"] == xia and native["to"] == people["小明"]
    route = dict(agent_id="xia", path=[native["id"]])
    history = action("inspect_contact", None, bearer=personal, **route)
    assert history["anchor_position"] == 2 and history["messages"][1]["content"] == INCOMING_NOTE
    assert not action("contact_peers", None, bearer=personal, agent_id="xia", source_message_ids=["other"])["contacts"]
    denied("inspect_contact", None, token, **route)
    denied("inspect_contact", None, personal, agent_id=state["agents"][0]["agent_id"], path=route["path"])
    assert not beta.api("GET", "chat", token=personal)["scopes"]
    print("PASS: native direct contact receipt, exact anchor and cross-user isolation.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("chat", "pg-bin", "oi-bin", "miniredis"):
        parser.add_argument("--" + flag, type=lambda v: Path(v).resolve(), required=flag != "miniredis")
    parser.add_argument("--oi", type=Path, default=ROOT.parent/"loom-oi")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="chat-e2e-") as tmp, ExitStack() as stack:
        root = Path(tmp)
        if os.name == "nt":
            binary = os.getenv("LOOM_TEST_BIN", ROOT/"target/debug/loom-harness.exe")
            os.environ["LOOM_TEST_BIN"] = str(shutil.copyfile(binary, root/"loom-harness.exe"))
        exercise(stack, root, bootstrap(stack, args, root))
