"""Live, isolated DeepSeek Flash check of a single Agent before and after connecting Chat."""
import argparse
import json
import os
from pathlib import Path
import secrets
import tempfile
import time
from contextlib import ExitStack
from urllib.parse import urlsplit

from harness import Instance, ROOT


def exercise(cfg, root, model_key):
    for field in ("url", "redis_url", "database_url"):
        assert urlsplit(cfg[field]).hostname in ("127.0.0.1", "localhost")
    token = secrets.token_hex(24)
    aid = "friday" + secrets.token_hex(3)
    env = dict(LOOM_AUTH_JSON=json.dumps({token: {"owner": "tester", "admin": True}}),
               LOOM_NAMESPACE=cfg["realm"], LOOM_DATABASE_URL=cfg["database_url"],
               LOOM_EVENT_BUS="redis", LOOM_REDIS_URL=cfg["redis_url"],
               LOOM_REDIS_STREAM=cfg["redis_stream"], DEEPSEEK_API_KEY=model_key, LOOM_WORKERS="4")
    ra = Instance(env=env, home=root / "ra", start=False)
    ra.env = {k: v for k, v in ra.env.items() if k in env or k in ("LOOM_BIND", "LOOM_HOME")
              or not k.startswith(("LOOM_", "OI_", "DEEPSEEK_"))}
    work = f"agents/{aid}/work"

    def api(method, path, body=None):
        key = secrets.token_hex(16) if method == "POST" else None
        return ra.api(method, path, body, token=token, key=key)

    def runs():
        return [r for r in api("GET", "runs") if r["agent_id"] == aid]

    def idle(previous):
        limit = time.monotonic() + 100
        while time.monotonic() < limit:
            latest = runs()
            if len(latest) > previous and all(r["status"] in ("completed", "failed", "cancelled")
                                              for r in latest):
                time.sleep(.7)
                if len(runs()) == len(latest):
                    break
            time.sleep(.4)
        else:
            raise TimeoutError("waiting for the Agent to finish")
        assert all(r["status"] == "completed" for r in latest), [r.get("error") for r in latest]

    def talk(text, **options):
        before = len(runs())
        delivery = api("POST", work, dict(content=text, **options))
        idle(before)
        rows = api("GET", work)["items"]
        print("单聊", [(r["role"], r["content"][:70]) for r in rows[-2:]], flush=True)
        return delivery, rows

    def chat(action, **kwargs):
        return api("POST", "chat", dict(action=action, arguments=kwargs))

    try:
        ra.start()
        name = "Friday " + aid[-6:]
        api("POST", "agents", dict(id=aid, name=name, model="deepseek-flash"))
        launch, rows = talk("帮我跟进网站上线排期。先问我想哪天上线，等我回复。")
        assert len(rows) == 2 and rows[-1]["role"] == "assistant"
        quote = rows[-1]["message_id"]
        _, rows = talk("另外还有简历的事，先问我想投什么岗位。")
        assert len(rows) == 4 and rows[-1]["role"] == "assistant"
        cont, rows = talk("就定下周三，帮我确认一下原来的事。", reply_to=quote)
        assert cont["matter_id"] == launch["matter_id"]
        assert len(rows) == 6 and rows[-1]["role"] == "assistant" and "三" in rows[-1]["content"]
        count = len(rows)
        _, rows = talk("这条消息只用来留档，请不要给我发任何消息。")
        assert len(rows) == count + 1 and rows[-1]["role"] == "user"

        ra.stop()
        ra.env["LOOM_CHAT_JSON"] = json.dumps({k: cfg[k] for k in (
            "url", "instance_ref", "issuer", "channel", "app", "owners", "token_env")})
        ra.env[cfg["token_env"]] = cfg["credential"]
        ra.start()
        state = api("GET", "chat")
        actor = next(a["actor"] for a in state["agents"] if a["name"] == name)
        baseline = {s["scope_id"] for s in state["scopes"]}
        title = "发布演练" + aid[-6:]
        group = chat("create_group", title=title, members=[actor])["scope_id"]
        before = len(runs())
        chat("send_message", scope_id=group, mentions=[actor],
             content="模拟发布没通过，原因是镜像标签拼错了。请在群里只说没通过，具体原因单独私聊我。")
        idle(before)
        messages = chat("read_history", scope_id=group)["messages"]
        public = [m["content"] for m in messages if m["author"] == actor]
        private = [m["content"] for m in api("GET", work)["items"][len(rows):]]
        print("群聊", public, "单聊", private, flush=True)
        assert len(public) == 1 and "标签" not in public[0] and "镜像" not in public[0]
        assert len(private) == 1 and "标签" in private[0]
        assert {s["scope_id"] for s in api("GET", "chat")["scopes"]} - baseline == {group}
        _, after = talk(f"请去「{title}」群发一句「复核结束」，不需要再私聊回复我。")
        history = chat("read_history", scope_id=group)["messages"]
        updates = [m["content"] for m in history if m["author"] == actor]
        print("从私聊主动到群里发言", updates, flush=True)
        assert len(updates) == 2 and "复核结束" in updates[-1] and "标签" not in updates[-1]
        assert len(after) == len(rows) + 2 and after[-1]["role"] == "user"
        ra.stop()
        del ra.env["LOOM_CHAT_JSON"], ra.env[cfg["token_env"]]
        ra.start()
        assert api("GET", work)["items"][-2]["content"] == private[0]
        print("PASS: detached Chat, same direct history and no duplicate conversation.")
    finally:
        try:
            if ra.proc and ra.proc.poll() is None:
                history = runs()
                models = [m for r in history for m in api("GET", f"runs/{r['id']}/model-calls")]
                calls = [c for r in history for c in api("GET", f"runs/{r['id']}/tool-calls")]
                print("Runs", len(history), "models", len(models), "tools", len(calls),
                      [(c["tool_id"], c["status"], c.get("arguments", {}).get("operation")) for c in calls], flush=True)
                assert models and all(m["provider_model"] == "deepseek-flash" for m in models)
                assert all(c["status"] == "completed" for c in calls)
        finally:
            ra.stop()


if __name__ == "__main__":
    from chat_stack import bootstrap
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("chat", "pg-bin", "oi-bin", "miniredis"):
        parser.add_argument("--" + flag, type=Path, required=flag != "miniredis")
    parser.add_argument("--oi", type=Path, default=ROOT.parent / "loom-oi")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp, ExitStack() as stack:
        root = Path(tmp)
        exercise(bootstrap(stack, args, root), root, os.environ["DEEPSEEK_API_KEY"])
