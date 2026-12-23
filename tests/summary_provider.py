"""Synthetic stdio backends. Installed only into the private test PATH."""
import json
import os
from pathlib import Path
import sys
import time

codex = Path(sys.argv[0]).name == "codex"
profile = Path(os.environ["CODEX_HOME" if codex else "CLAUDE_CONFIG_DIR"])
assert os.environ["AITM_SUMMARY_CHILD"] == "1"
assert "ANTHROPIC_API_KEY" not in os.environ and "OPENAI_API_KEY" not in os.environ
assert profile.is_absolute() and (profile / "fixture").is_file()
args = sys.argv[1:]


def emit(**kwargs):
    print(json.dumps(kwargs), flush=True)


def reply(text, model):
    record = json.loads(text)
    assert set(record) == {"language", "request", "operation", "public_update"}
    assert "PRIVATE" not in text and "thinking" not in text
    with (profile / "calls").open("a") as calls:
        print(json.dumps([model, record]), file=calls)
    korean = record["language"] == "ko"
    if "quota" in record["request"]:
        return None
    if "invoice" in record["request"]:
        return "월별 청구서의 CSV 내보내기 형식을 점검하고 있습니다." if korean else "Checking CSV export formatting for monthly invoices."
    if "retry" in record["request"]:
        return "결제 재시도 시 중복 청구를 막는 테스트를 작성하고 있습니다." if korean else "Adding tests to prevent duplicate charges during payment retries."
    return "검색 결과의 정렬 순서를 확인하고 있습니다." if korean else "Checking the sort order of search results."


if codex:
    assert args == ["-s", "read-only", "-a", "never", "app-server"]
    for line in sys.stdin:
        req = json.loads(line)
        method = req["method"]
        if method == "initialized":
            continue
        if method == "initialize":
            result = dict(codexHome=str(profile))
        elif method == "account/read":
            result = dict(account=dict(type="chatgpt", email="test@example.invalid", planType="plus", workspaceName="Synthetic"),
                          userId="fixture-user", workspaceRouting=dict(chatgptAccountId="fixture", backendOrigin="https://chatgpt.com", accountRoutingOverride="NO_CONSTRAINT"))
        elif method == "thread/start":
            p = req["params"]
            assert p["isolatedDynamicTools"] and p["ephemeral"] and p["environments"] == p["dynamicTools"] == []
            assert p["modelProvider"] == "openai" and p["model"] == "gpt-5.3-codex"
            model = p["model"]
            result = dict(isolatedDynamicTools=True, model=model, modelProvider="openai", instructionSources=[],
                          thread=dict(id="synthetic-new", model=model, modelProvider="openai", ephemeral=True, environments=[]))
        elif method == "turn/start":
            p = req["params"]
            assert p["threadId"] == "synthetic-new"
            answer = reply(p["input"][0]["text"], model)
            emit(id=req["id"], result=dict(turn=dict(id="t")))
            time.sleep(1.6)
            if answer:
                emit(method="item/completed", params=dict(threadId="synthetic-new", turnId="t", item=dict(type="agentMessage", text=answer)))
            turn = dict(id="t", status="completed" if answer else "failed", error=dict(message="quota PRIVATE"))
            emit(method="turn/completed", params=dict(threadId="synthetic-new", turn=turn))
            continue
        else:
            raise AssertionError(method)
        emit(id=req["id"], result=result)
elif args == ["--safe-mode", "auth", "status", "--json"]:
    emit(loggedIn=True, authMethod="claude.ai", apiProvider="firstParty", subscriptionType="pro", email="test@example.invalid", configDirectory=str(profile))
else:
    assert "--safe-mode" in args and "--no-session-persistence" in args and "--strict-mcp-config" in args
    assert args[args.index("--tools")+1] == "" and "--resume" not in args
    model = args[args.index("--model")+1]
    assert model == "claude-sonnet-4-20250514"
    answer = reply(sys.stdin.read(), model)
    emit(is_error=False, subtype="success", modelUsage={model: {}}, result=answer)
