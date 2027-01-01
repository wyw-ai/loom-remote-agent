"""Exercise first-use via an isolated RA, OIS and two real OIC instances.

Set LOOM_TEST_BIN and pass --bundle <scripts/build-workspace.py output>
--code-mode <code-mode/app.yaml>. The default desktop is an empty temporary
directory. Only pass --desktop <existing folder> to keep the unique document.
The fixture uses a local scripted model and a temporary loopback Redis.
"""

import argparse
from contextlib import ExitStack, closing
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError
import xml.etree.ElementTree as ET
from zipfile import ZipFile

from environment_targets_e2e import redis_url
from harness import Instance, free_port
from oi_onboarding_e2e import request
from oi_workspace_e2e import eventually, launch, write


EXT = ".exe" if os.name == "nt" else ""


def install_host(stack, root, args, env, host, origin, key, directory):
    folder = root / host
    config = folder / "oic.yaml"
    oic = args.bundle / ("oic" + EXT)
    write(config, {
        "version": 1, "state_dir": "./client",
        "host": {"id": host, "name": "Windows" if host == "windows" else "Server"},
        "channel": {"id": host},
        "ois": {"url": origin, "credential_env": key},
    })
    launch(stack, oic, config, env, folder)

    def ctl(*parts):
        return subprocess.run([str(oic), "--config", str(config), *parts], env=env,
                              cwd=folder, capture_output=True, timeout=45)

    def run(*parts):
        result = ctl(*parts)
        assert not result.returncode, (host, parts[0], result.stderr[-500:], result.stdout[-250:])

    eventually(lambda: json.loads(ctl("status").stdout or b"{}").get("running"))
    manifest = args.bundle / "workspace-bundle/bundle.yaml"
    if host == "server":
        run("install", str(args.code_mode))
        run("run", "code-mode", "--set", "state_dir=" + str(folder / "programs"))
    pool = ["--set", "directory_mode=per_subject", "--set", "subject_kind=agent"] if host == "server" else []
    name = "Desktop" if host == "windows" else "Private"
    run("install", str(manifest), "--set", "root=" + str(directory),
        "--set", "name=" + name, "--set", "apps=filesystem", "--set", "read_only=false", *pool)


def bootstrap(stack, root, args, ra, env):
    realm = "first-" + secrets.token_hex(8)
    origin = f"http://127.0.0.1:{free_port()}"
    ois = args.bundle / ("ois" + EXT)
    cfg = root / "ois.yaml"
    channels = {"server": "TEST_SERVER", "windows": "TEST_WINDOWS"}
    for key in (*channels.values(), "TEST_ADMIN", "TEST_USER", "TEST_PEER", "TEST_LINK"):
        env[key] = secrets.token_hex(32)
    env["TEST_REDIS"] = redis_url(stack, root, env, args.oi)
    ra.env.update(LOOM_REDIS_URL=env["TEST_REDIS"], LOOM_NAMESPACE=realm)
    with ra.start(), closing(sqlite3.connect(ra.home / "state/loom.db")) as db:
        issuer, = db.execute("SELECT value FROM instance_settings WHERE name='instance_id'").fetchone()
    config = {
        "version": 1, "state_dir": "./store",
        "server": {"listen": origin.split("//")[1], "public_url": origin, "data_file": "./store/catalog.json"},
        "admin": {"token_env": "TEST_ADMIN"},
        "core": {"realm": realm, "endpoint": "ois", "redis_url_env": "TEST_REDIS",
                 "peers": {"ra": {"key_env": "TEST_LINK", "consumer_token_env": "TEST_PEER", "forward_caller": True}}},
        "channels": {host: {"expected_host_id": host, "credential_env": key, "managed_apps": ["workspace-manager"],
                            "project_credential_env": "TEST_USER", "management_credential_env": "TEST_USER"}
                     for host, key in channels.items()},
        "instance_grants": [{"access": {"credential_env": "TEST_USER"}, "channel": "server",
                             "app": "code-mode", "actions": ["execute"]}],
    }
    config["channels"]["server"]["delegate_actions"] = ["code-mode.execute"]
    write(cfg, config)
    temporary = stack.enter_context(ExitStack())
    launch(temporary, ois, cfg, env, root)
    instance = eventually(lambda: request(origin + "/.well-known/loom-oi"))["instance_id"]
    (root / "private").mkdir()
    for host, key in channels.items():
        directory = args.desktop if host == "windows" else root / "private"
        install_host(stack, root, args, env, host, origin, key, directory)

    def published():
        items = request(origin + "/api/v1/instances", token=env["TEST_ADMIN"])["items"]
        projects = {r["channel"]: r for r in items if r.get("metadata", {}).get("workspace_id")}
        if len(projects) == 2:
            return projects

    projects = eventually(published)
    private, windows = [projects[host]["id"] for host in channels]
    executor = eventually(lambda: next((r["id"] for r in request(
        origin + "/api/v1/consumer/instances", token=env["TEST_USER"])["instances"] if r["app"] == "code-mode"), None))
    pair = request(origin + "/api/v1/consumer/pairings", {})
    request(origin + pair["verification_path"] + "/approve", {
        "user_code": pair["user_code"], "instances": [private, windows, executor],
        "subjects": {private: {"kind": "agent", "namespace": issuer, "peer": "ra", "owner": "qa",
                               "expires_at_ms": int((time.time() + 3600) * 1000),
                               "actions": ["read_file", "write_file", "directory_info"]}},
    }, token=env["TEST_ADMIN"])
    env["TEST_PEER"] = request(origin + "/api/v1/consumer/pairings/" + pair["id"] + "/token",
                               {"device_code": pair["device_code"]})["access_token"]
    # Restart only our OIS, with the newly granted consumer on its Core peer.
    temporary.close()
    launch(stack, ois, cfg, env, root)

    def ready():
        rows = request(origin + "/api/v1/consumer/instances", token=env["TEST_PEER"])["instances"]
        if len(rows) == 3 and all(r["ready"] for r in rows):
            return {r["id"]: r for r in rows}
    catalog = eventually(ready)
    assert catalog[private]["subject_source"] == "core"
    print("PASS two OICs and an Agent-bound workspace published on real OIS", flush=True)

    peer = {"realm": realm, "endpoint": "ois", "peer": "ra", "origin": origin,
            "redis_url_env": "TEST_REDIS", "key_env": "TEST_LINK", "consumer_token_env": "TEST_PEER",
            "executor": {"instance_ref": executor, "action": "execute",
                         "expected_source": {"channel": "server", "app": "code-mode", "action": "execute"}}}
    ra.env.update({k: env[k] for k in ("TEST_REDIS", "TEST_LINK", "TEST_PEER")})
    ra.env.update(LOOM_OI_LOCAL_URL=origin, LOOM_OI_LOCAL_INSTANCE_ID=instance, LOOM_OI_LOCAL_OWNER="qa",
                  LOOM_OI_LOCAL_WORKSPACE_TOKEN=env["TEST_PEER"], LOOM_OI_PEERS=json.dumps({instance: peer}))
    with ra.start():
        ra.api("POST", "agents", {"id": "provision"})

        # OIS readiness precedes the first asynchronous RA catalog sync.
        def discovered_workspaces():
            rows = ra.api("GET", "agents/provision/capabilities?all=true", token="admin-token")
            found = {r["host"]: r for r in rows if r["kind"] == "workspace" and r["ready"]}
            return found if len(found) == 2 else None

        workspace = eventually(discovered_workspaces)
        assert set(workspace) == {"windows", "server"}
        return workspace


WORD = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
REL = "http://schemas.openxmlformats.org/package/2006/relationships"
DOC_REL = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"


def resume_parts():
    """Small, entirely fictional Word document, emitted as tool input."""
    paragraphs = [
        ("Title", "林澄　软件开发工程师"),
        ("Normal", "示例简历（虚构）　北京　lin.cheng@example.com"),
        ("Heading1", "个人简介"),
        ("Normal", "有五年后台开发经验，主要负责订单、库存和数据同步服务。擅长用链路追踪定位性能问题，熟悉从需求澄清到上线复盘的开发流程。"),
        ("Heading1", "工作经历"),
        ("Heading2", "青岚科技　后台开发工程师　2023 年 7 月至今"),
        ("Normal", "负责订单服务。将逐条库存校验改为批量查询，高峰期接口的第 95 百分位延迟从 480 毫秒降至 190 毫秒。"),
        ("Normal", "为订单重试增加幂等校验，补齐超时、重复提交与库存不足等场景的自动化测试。"),
        ("Heading2", "星湖软件　软件工程师　2021 年 7 月至 2023 年 6 月"),
        ("Normal", "开发门店数据同步任务，为异常记录保留重试入口。与运营团队一起改进对账流程，将每日核对用时从 90 分钟缩短至 20 分钟。"),
        ("Heading1", "技术能力"),
        ("Normal", "使用 Java、Python 和 SQL 开发服务，熟悉 PostgreSQL 索引优化、Redis 缓存和容器部署。"),
        ("Heading1", "教育经历"),
        ("Normal", "青岚大学　计算机科学与技术学士　2017 年至 2021 年"),
    ]
    body = "".join(
        f'<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>'
        for style, text in paragraphs
    )
    files = {
        "[Content_Types].xml": """<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
<Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>""",
        "_rels/.rels": f'<Relationships xmlns="{REL}"><Relationship Id="rId1" Type="{DOC_REL}/officeDocument" Target="word/document.xml"/></Relationships>',
        "word/_rels/document.xml.rels": f'<Relationships xmlns="{REL}"><Relationship Id="rId1" Type="{DOC_REL}/styles" Target="styles.xml"/></Relationships>',
        "word/document.xml": f"""<w:document xmlns:w="{WORD}"><w:body>{body}
<w:sectPr><w:pgSz w:w="12240" w:h="15840"/>
<w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>
</w:body></w:document>""",
        "word/styles.xml": f"""<w:styles xmlns:w="{WORD}">
<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/>
<w:pPr><w:spacing w:after="120" w:line="264" w:lineRule="auto"/></w:pPr>
<w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="Microsoft YaHei"/><w:sz w:val="24"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/><w:basedOn w:val="Normal"/>
<w:pPr><w:keepNext/></w:pPr><w:rPr><w:b/><w:sz w:val="38"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/>
<w:pPr><w:keepNext/><w:spacing w:before="240"/><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:sz w:val="30"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:basedOn w:val="Normal"/>
<w:pPr><w:keepNext/><w:spacing w:before="80"/><w:outlineLvl w:val="1"/></w:pPr><w:rPr><w:b/></w:rPr></w:style>
</w:styles>""",
    }
    return [{"path": path, "content": text} for path, text in files.items()]


def verify_docx(path, receipt):
    assert receipt["state"] == "applied" and receipt["created"] and receipt["path"] == path.name
    assert not path.is_symlink() and path.stat().st_size == receipt["bytes_written"]
    with ZipFile(path) as archive:
        assert archive.testzip() is None
        assert archive.namelist() == [part["path"] for part in resume_parts()]
        for part in resume_parts():
            data = archive.read(part["path"])
            assert data == part["content"].encode("utf-8")
            ET.fromstring(data)
        document = ET.fromstring(archive.read("word/document.xml"))
        assert "林澄" in "".join(document.itertext())
    print("PASS newly created DOCX with verified OOXML parts and receipt:", path, flush=True)


class Model(BaseHTTPRequestHandler):
    """Return only each requested step, leaving routing and execution to RA."""

    def log_message(self, *args):
        pass

    def do_POST(self):
        if not self.path.endswith("/chat/completions"):
            return self.send_error(404)
        s = self.server
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        msg = {"role": "assistant", "content": getattr(s, "final", "Done")}
        try:
            tools = {r["function"]["name"]: r["function"] for r in req["tools"]}
            last = req["messages"][-1]
            if s.steps:
                name, args = s.steps.pop(0)
                assert name in tools, (name, list(tools))
                if callable(args):
                    args = args(tools, last)
                msg = {"role": "assistant", "content": None, "tool_calls": [{
                    "id": "call_" + secrets.token_hex(6), "type": "function",
                    "function": {"name": name, "arguments": json.dumps(args, ensure_ascii=False)},
                }]}
        except Exception as exc:
            s.error = exc
        finish = "tool_calls" if "tool_calls" in msg else "stop"
        text = json.dumps({"choices": [{"message": msg, "finish_reason": finish}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(text)))
        self.end_headers()
        self.wfile.write(text)


def targets(tools, operation="write_file"):
    schema = tools[operation]["parameters"]
    return set(schema["properties"].get("target", {}).get("enum", []))


def check_personal_tools(tools, workspace):
    # No shared write or read route can be used before the explicit decision.
    assert "Windows" in tools["remote_agent_inspect"]["description"]
    assert workspace["windows"]["ref"] not in json.dumps(tools)
    assert targets(tools) <= {workspace["server"]["target"]}
    assert targets(tools, "read_file") <= {workspace["server"]["target"]}
    assert "zip_entries" in tools["write_file"]["parameters"]["properties"]


def exercise(ra, workspace, model, desktop, agent, allow, *, extra_files=False):
    server, windows = workspace["server"], workspace["windows"]
    filename = "示例简历-林澄-" + secrets.token_hex(8) + ".docx"
    draft = "林澄 软件开发工程师 " + secrets.token_hex(8)
    draft_name = "draft.txt"

    def begin(tools, last):
        check_personal_tools(tools, workspace)
        assert last["role"] == "user"
        return {"path": draft_name, "mode": "create", "content": draft}

    def request_write(tools, last):
        check_personal_tools(tools, workspace)
        found = json.loads(last["content"])
        items = found.get("structuredContent", found)["items"]
        desktop_item, = [i for i in items if i["host"] == "windows"]
        assert desktop_item["target"] == windows["target"]
        assert desktop_item["ref"] == windows["ref"]
        action, = desktop_item["actions"]
        assert action["name"] == "write_file" and action["status"] == "ask" and not action["active"]
        return {"ref": desktop_item["ref"], "actions": [action["id"]],
                "reason": "需要 Windows 桌面的文件写入工具来交付简历"}

    def publish(tools, last):
        receipt = json.loads(last["content"])
        activated = receipt.get("structuredContent", receipt)
        assert activated["status"] == "allow" and activated["active"]
        assert activated["target"] == windows["target"]
        assert targets(tools) == {server["target"], windows["target"]}
        assert "target" in tools["write_file"]["parameters"]["required"]
        assert windows["target"] not in targets(tools, "read_file")
        return {"target": activated["target"], "path": filename, "mode": "create", "zip_entries": resume_parts()}

    def read_draft(tools, last):
        check_personal_tools(tools, workspace)
        return {"path": draft_name}

    ra.api("POST", "agents", {"id": agent})
    sid = ra.api("POST", "sessions", {"agent_id": agent})["id"]
    model.error = None
    model.final = "可以使用 Windows 桌面的文件写入工具来交付简历吗？同意后其他会话也可以使用，直到你撤销。"
    model.steps = [
        ("write_file", begin),
        ("remote_agent_inspect", {"resource":"capability", "view":"discover", "query": "Windows"}),
        ("remote_agent_access", request_write),
    ]
    asked = ra.send(sid, "制作一份虚构的 Word 简历，先保存个人草稿，征得同意后放到 Windows 桌面。")["run_id"]
    outcome = ra.wait(asked, timeout=60)
    if model.error:
        raise model.error
    assert outcome["status"] == "completed" and not model.steps, (outcome.get("error"), len(model.steps))
    before = ra.api("GET", f"runs/{asked}/tool-calls")
    assert len(before) == 3 and all(c["status"] == "completed" for c in before)
    assert before[0]["binding"]["source"]["channel"] == "server"
    assert before[0]["result"]["structuredContent"]["created"]
    call = before[-1]
    assert call["tool_id"] == "remote_agent.access"
    assert set(call["arguments"]) == {"ref", "actions", "reason"}
    request = call["result"]
    assert request["status"] == "ask" and request["pending"] and request["request_id"]
    assert request["ref"] == windows["ref"] and request["actions"] == call["arguments"]["actions"]
    assert not (desktop / filename).exists()
    assert not ra.api("GET", "access-requests?agent_id=" + agent, token="admin-token")
    entries = ra.api("GET", f"agents/{agent}/access", token="admin-token")["items"]
    pending, = [row for row in entries if row.get("pending")]
    assert pending["request_id"] == request["request_id"] and pending["ref"] == windows["ref"]
    operation = "allow" if allow else "deny"
    path = f'agents/{agent}/access/{pending["id"]}/{operation}'
    try:
        ra.api("POST", path, {"request_id": request["request_id"]}, token="approve-token", key="unauthorized-" + agent)
    except HTTPError as exc:
        assert exc.code == 403
        exc.close()
    else:
        raise AssertionError("ordinary approver could modify device access")
    reply = "同意使用 Windows 桌面写入工具。" if allow else "这次拒绝写入，读一下自己的草稿就好。"

    def decide(tools, last):
        check_personal_tools(tools, workspace)
        assert last["role"] == "user" and last["content"] == reply
        return {"operation": operation, "request_id": request["request_id"]}

    model.final = "Done"
    model.steps = [
        ("remote_agent_access", decide),
        ("write_file", publish) if allow else ("read_file", read_draft),
    ]
    if extra_files:
        # Only exercise extra writes in the isolated desktop fixture. Direct
        # and Code Mode calls share a grant for the tool, not one set of inputs.
        model.steps.extend([
            ("refresh_context", {"scopes": ["tools"]}),
            ("write_file", {"target": windows["target"], "path": "second.txt",
                            "mode": "create", "content": "another file"}),
            ("code_exec", {"code": "return tools.call('write_file',{target="
                                   + json.dumps(windows["target"])
                                   + ",path='third.txt',mode='create',content='via Code Mode'})"}),
        ])
    rid = ra.send(sid, reply)["run_id"]
    assert rid != asked
    outcome = ra.wait(rid, timeout=60)
    if model.error:
        raise model.error
    assert outcome["status"] == "completed" and not model.steps, (outcome.get("error"), len(model.steps))
    decision, last, *extra = ra.api("GET", f"runs/{rid}/tool-calls")
    assert decision["tool_id"] == "remote_agent.access" and decision["status"] == "completed"
    assert decision["arguments"] == {"operation": operation, "request_id": request["request_id"]}
    assert "approval_decision" not in decision
    assert decision["result"]["status"] == ("allow" if allow else "ask")
    assert last["status"] == "completed", last.get("error")
    if extra_files:
        refresh, direct, code, child = extra
        assert refresh["status"] == "completed"
        assert direct["status"] == "completed", direct.get("error")
        assert (desktop / "second.txt").read_text(encoding="utf-8") == "another file"
        assert code["tool_id"] == "code_exec"
        assert child["parent_id"] == code["id"] and child["status"] == "completed"
        assert (desktop / "third.txt").read_text(encoding="utf-8") == "via Code Mode"
        print("PASS one tool grant survives refresh and accepts distinct direct and Code Mode inputs", flush=True)
    else:
        assert not extra
    result = last["result"]["structuredContent"]
    if allow:
        assert last["binding"]["source"]["channel"] == "windows"
        verify_docx(desktop / filename, result)
    else:
        assert last["binding"]["source"]["channel"] == "server"
        assert result["text"] == draft
        assert not (desktop / filename).exists()
    print("PASS", agent, "approval" if allow else "denial", "and continuation in Run", rid, flush=True)

    # A different session reuses the private workspace and the tool decision.
    sid = ra.api("POST", "sessions", {"agent_id": agent})["id"]
    model.steps = [
        ("read_file", {"path": draft_name}),
        ("remote_agent_inspect", {"resource":"capability", "view":"discover", "query":"Windows"}),
    ]
    next_id = ra.send(sid, "继续读我自己的草稿，再看一下 Windows 上的工具权限")["run_id"]
    assert next_id != rid
    assert ra.wait(next_id, timeout=45)["status"] == "completed"
    if model.error:
        raise model.error
    read, visible = ra.api("GET", f"runs/{next_id}/tool-calls")
    assert read["result"]["structuredContent"]["text"] == draft
    found = visible["result"]
    item, = [row for row in found.get("structuredContent", found)["items"] if row["ref"] == windows["ref"]]
    action, = item["actions"]
    assert action["status"] == ("allow" if allow else "ask"), action
    assert not action.get("pending")
    return draft


def preapproved(ra, workspace, model, desktop):
    """Exercise explicit activation, then refresh the directory in this Run."""
    windows, server = workspace["windows"], workspace["server"]
    agent = "carol"
    created = ra.api("POST", "agents", {"id": agent})
    scope = [{"ref": windows["ref"], "actions": ["write_file"]}]
    personal = created["default_selection"]
    ra.api("PATCH", "agents/" + agent, {
        "allowed_selection": personal + scope, "default_selection": personal,
    }, token="admin-token")
    sid = ra.api("POST", "sessions", {"agent_id": agent})["id"]
    filename, content = "preapproved.txt", secrets.token_hex(12)

    def select(tools, last):
        check_personal_tools(tools, workspace)
        found = json.loads(last["content"])
        items = found.get("structuredContent", found)["items"]
        item, = [i for i in items if i["host"] == "windows"]
        action, = item["actions"]
        assert item["ref"] == windows["ref"] and action["status"] == "allow" and not action["active"]
        return {"ref": item["ref"], "actions": [action["id"]]}

    def refresh(tools, last):
        receipt = json.loads(last["content"])
        active = receipt.get("structuredContent", receipt)
        assert active["status"] == "allow" and active["active"] and active["target"] == windows["target"]
        assert targets(tools) == {server["target"], windows["target"]}
        return {"scopes": ["tools"]}

    def write_marker(tools, last):
        receipt = json.loads(last["content"])
        assert receipt["blocked"] == [] and receipt["removed_routes"] == []
        assert targets(tools) == {server["target"], windows["target"]}
        assert windows["target"] not in targets(tools, "read_file")
        return {"target": windows["target"], "path": filename, "mode": "create", "content": content}

    model.error = None
    model.steps = [
        ("remote_agent_inspect", {"resource":"capability", "view":"discover", "query": "Desktop"}),
        ("remote_agent_access", select),
        ("refresh_context", refresh),
        ("write_file", write_marker),
    ]
    rid = ra.send(sid, "使用已获允许的 Windows 桌面写入测试文件")["run_id"]

    def done():
        if model.error:
            raise model.error
        assert not ra.api("GET", "access-requests?agent_id=" + agent, token="admin-token")
        status = ra.api("GET", "runs/" + rid)["status"]
        return status if status in ("completed", "failed", "cancelled") else None

    assert eventually(done, timeout=60) == "completed" and not model.steps
    calls = ra.api("GET", f"runs/{rid}/tool-calls")
    assert len(calls) == 4 and all(c["status"] == "completed" for c in calls)
    assert calls[-1]["binding"]["source"]["channel"] == "windows"
    assert (desktop / filename).read_text(encoding="utf-8") == content
    print("PASS already-allowed selection and manual refresh without a second approval", flush=True)


def verify(ra, workspace, model, root, desktop):
    temporary = desktop == root / "Desktop"
    alice = exercise(ra, workspace, model, desktop, "alice", True, extra_files=temporary)
    bob = exercise(ra, workspace, model, desktop, "bob", False)
    drafts = list((root / "private").rglob("draft.txt"))
    assert len(drafts) == 2 and {p.read_text(encoding="utf-8") for p in drafts} == {alice, bob}
    if temporary:
        files = list(desktop.iterdir())
        assert len(files) == 3 and sum(p.suffix == ".docx" for p in files) == 1
        preapproved(ra, workspace, model, desktop)
    print("PASS independent Agent directories, cross-Session persistence and independent tool decisions", flush=True)


def main():
    if not __debug__:
        raise RuntimeError("Assertions are required")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--code-mode", type=Path, required=True)
    parser.add_argument("--oi", type=Path, default=Path(__file__).resolve().parents[2] / "loom-oi")
    parser.add_argument("--desktop", type=Path)
    args = parser.parse_args()
    args.bundle = args.bundle.resolve(strict=True)
    args.code_mode = args.code_mode.resolve(strict=True)
    for k in list(os.environ):
        if k.upper().startswith(("LOOM_", "OI_", "OIC_", "OIS_", "DEEPSEEK_")) and k != "LOOM_TEST_BIN":
            del os.environ[k]
    os.environ["NO_PROXY"] = "*"
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="ra-first-")))
        if not args.desktop:
            args.desktop = root / "Desktop"
            args.desktop.mkdir()
        args.desktop = args.desktop.resolve(strict=True)
        assert args.desktop.is_dir()
        model = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Model))
        threading.Thread(target=model.serve_forever, daemon=True).start()
        stack.callback(model.shutdown)
        ra = Instance(home=root / "ra", start=False)
        ra.env.update(LOOM_DEFAULT_MODEL="probe",
                      LOOM_MODEL_ROUTES=json.dumps({"probe": {"model": "fixture", "base_url": f"http://127.0.0.1:{model.server_port}"}}))
        workspace = bootstrap(stack, root, args, ra, dict(os.environ))
        ra.env["LOOM_AGENT_DEFAULTS_JSON"] = json.dumps({"qa": {
            "personal_workspace": workspace["server"]["ref"],
            "discover": [{"ref": workspace["windows"]["ref"], "actions": ["write_file"]}],
        }})
        with ra.start():
            verify(ra, workspace, model, root, args.desktop)


if __name__ == "__main__":
    main()
