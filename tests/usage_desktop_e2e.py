"""Drive the native Usage dashboard against private fixture data on macOS."""
import argparse
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import uuid
from macos_background import ForegroundCheck
from usage_comparison import seed as seed_comparison
from usage_dashboard import logs, put, ROOT, THREAD


def fake_clients(root, bins):
    root.mkdir()
    def executable(name, code):
        path = root/name
        put(path, f"#!{sys.executable}\n" + """import os,pathlib
if pids := os.environ.get('AITM_TEST_PIDS'):
    (pathlib.Path(pids)/str(os.getpid())).write_text(pathlib.Path(__file__).name)
""" + code)
        path.chmod(0o755)
    executable("codex", """import sys,json,time
assert sys.argv[1:] in (['-s', 'read-only', '-a', 'never', 'app-server'], ['app-server']), sys.argv[1:]
now=int(time.time())
for line in sys.stdin:
    r=json.loads(line)
    if r['method']=='initialized':
        print(json.dumps({'method':'account/updated','params':{'authMode':'chatgpt','planType':'pro','reason':'workspaceRoutingReady'}}),flush=True)
        continue
    if r['method']=='initialize':out={}
    elif r['method']=='account/read':
        assert r['params']=={'refreshToken':False}
        out={'account':{'type':'chatgpt','email':'fixture@example.test','planType':'pro'}}
    elif r['method']=='account/rateLimits/read':
        out={'rateLimits':{'limitId':'codex','primary':{'windowDurationMins':300,'usedPercent':26,'resetsAt':now+7200},'secondary':{'windowDurationMins':10080,'usedPercent':61,'resetsAt':now+172800},'credits':{'hasCredits':True,'unlimited':False,'balance':'58980.14'}},'rateLimitResetCredits':{'availableCount':2,'credits':[{'status':'available','resetType':'codexRateLimits','expiresAt':now+432000},{'status':'available','resetType':'codexRateLimits','expiresAt':None}]}}
    else: raise RuntimeError('unexpected method')
    print(json.dumps({'id':r['id'],'result':out}),flush=True)
""")
    executable("claude", """import json,sys
assert sys.argv[1:]==['auth','status']
print(json.dumps({'loggedIn':True,'authMethod':'claude.ai','email':'fixture@example.test','orgId':'demo'}))
""")
    executable("agy", """import sys,json,datetime
assert sys.argv[1:]==['usage','--json']
now=datetime.datetime.now(datetime.timezone.utc)
r5=(now+datetime.timedelta(hours=3)).isoformat().replace('+00:00','Z')
r7=(now+datetime.timedelta(days=4)).isoformat().replace('+00:00','Z')
print(json.dumps({'status':'SUCCESS','plan':'Google AI Ultra','command':{'name':'usage','data':{'groups':[{'name':'Gemini Models','buckets':[{'id':'g-5h','window':'5h','remaining_fraction':0.95,'reset_time':r5},{'id':'g-7d','window':'weekly','remaining_fraction':0.61,'reset_time':r7}]},{'name':'Claude and GPT models','buckets':[{'id':'c-7d','window':'weekly','remaining_fraction':1.0}]}]}}}))
""")
    executable("tokscale", """import os,sys,json,time,pathlib,datetime
if sys.argv[1:]==['--version']:print('tokscale 4.23.1')
else:
    assert sys.argv[1:]==['usage','--json']
    v=json.loads((pathlib.Path(os.environ['TOKSCALE_CONFIG_DIR'])/'settings.json').read_text())
    disabled=set(v['usage']['disabledProviders'])
    assert len(disabled)==14
    now=int(time.time())
    now_dt=datetime.datetime.now(datetime.timezone.utc)
    if 'claude' not in disabled:
        print(json.dumps([{'provider':'Claude','plan':'Max','freshness':{'fetched_at':now,'stale':False},'metrics':[{'label':'Session','used_percent':18},{'label':'Opus','used_percent':49}]}]))
    elif 'antigravity' not in disabled:
        r5=(now_dt+datetime.timedelta(hours=3)).isoformat().replace('+00:00','Z')
        r7=(now_dt+datetime.timedelta(days=4)).isoformat().replace('+00:00','Z')
        print(json.dumps([
            {'provider':'Antigravity','account':{'id':'gemini-models','label':'Gemini Models','is_active':True},'plan':'Google AI Ultra','email':None,'freshness':{'fetched_at':now,'stale':False},'metrics':[{'label':'5h','used_percent':5.0,'remaining_percent':95.0,'resets_at':r5},{'label':'weekly','used_percent':39.0,'remaining_percent':61.0,'resets_at':r7}]},
            {'provider':'Antigravity','account':{'id':'claude-gpt','label':'Claude and GPT models','is_active':True},'plan':'Google AI Ultra','email':None,'freshness':{'fetched_at':now,'stale':False},'metrics':[{'label':'weekly','used_percent':0.0,'remaining_percent':100.0}]}
        ]))
    elif 'grok' not in disabled:
        r7=(now_dt+datetime.timedelta(days=2)).isoformat().replace('+00:00','Z')
        print(json.dumps([{'provider':'Grok','plan':'SuperGrok','email':'grok@example.test','freshness':{'fetched_at':now,'stale':False},'metrics':[{'label':'Weekly','used_percent':13.0,'remaining_percent':87.0,'resets_at':r7}]}]))
    elif 'copilot' not in disabled:
        print(json.dumps([{'provider':'Copilot','plan':'Individual','email':None,'freshness':{'fetched_at':now,'stale':False},'metrics':[{'label':'Chat','used_percent':0.0,'remaining_percent':100.0,'resets_at':'2027-01-01'},{'label':'Completions','used_percent':0.0,'remaining_percent':100.0,'resets_at':'2027-01-01'},{'label':'Premium','used_percent':100.0,'remaining_percent':0.0,'resets_at':'2027-01-01'}]}]))
    else:
        print('[]')
""")
    executable("aitm-usage-events", """import os,sys,time,pathlib
gate=os.environ.get('AITM_TEST_SCAN_GATE')
if gate:
    while not pathlib.Path(gate).exists():time.sleep(.1)
if (pathlib.Path(os.environ['AITM_HOME'])/'fail-event-scan').exists():sys.exit(1)
binary=os.environ['AITM_TEST_EVENTS']
os.execv(binary,[binary])
""")


def custom_date_logs(profile):
    rows = [dict(type="session_meta", payload=dict(id=THREAD, cwd="/tmp/synthetic", model_provider="openai"))]
    # The first and last events fall outside the selected Seoul dates.
    for stamp, tokens in [("2026-12-08T14:59:00Z", 263), ("2026-12-08T15:01:00Z", 262),
                          ("2026-12-10T14:59:00Z", 396), ("2026-12-10T15:01:00Z", 399)]:
        rows.extend([
            dict(type="turn_context", timestamp=stamp, payload=dict(model="gpt-5")),
            dict(type="event_msg", timestamp=stamp, payload=dict(type="token_count", info=dict(
                last_token_usage=dict(input_tokens=tokens-30, output_tokens=30)))),
        ])
    put(profile/f".codex/sessions/rollout-2026-12-08T14-59-00-{THREAD}.jsonl",
        "".join(json.dumps(row)+"\n" for row in rows))


def connection_log(profile, tokens):
    # Keep event times distinct from the file's modification time.
    stamp = (datetime.now(timezone.utc)-timedelta(minutes=3)).isoformat(timespec="seconds")
    path = profile/f".codex/sessions/rollout-2026-12-11T00-00-00-{THREAD}.jsonl"
    if not path.exists():
        meta = dict(type="session_meta", payload=dict(id=THREAD, cwd="/tmp/synthetic", model_provider="openai"))
        put(path, json.dumps(meta)+"\n")
    rows = [
        dict(type="turn_context", timestamp=stamp, payload=dict(model="gpt-5")),
        dict(type="event_msg", timestamp=stamp, payload=dict(type="token_count", info=dict(
            last_token_usage=dict(input_tokens=tokens-10, output_tokens=10)))),
    ]
    with path.open("a", encoding="utf-8") as stream:
        stream.writelines(json.dumps(row)+"\n" for row in rows)


def journey(bins, output, lang, size, custom_dates_only=False, connection_only=False,
            comparison_only=False, package_capture=False, subscriptions_only=False):
    with tempfile.TemporaryDirectory(prefix="aitm-usage-ui-") as tmp, ForegroundCheck() as foreground:
        foreground.track(os.getpid())
        root = Path(tmp)
        home = root/"data"
        profile = root/"profile"
        if not comparison_only:
            fake_clients(root/"bin", bins)
        today = datetime.now(timezone.utc).replace(hour=3, minute=25, second=0, microsecond=0)
        days = [190, 124, 91, 52, 15, 7, 6, 5, 4, 3, 2, 2, 1, 0]
        times = [(today-timedelta(days=d)+timedelta(hours=int(i==11)*4)).isoformat() for i,d in enumerate(days)]
        spike = (today-timedelta(days=2)).date().isoformat()
        if comparison_only:
            config = seed_comparison(profile)
        elif connection_only:
            config = profile/".config/tokscale"
            put(config/"settings.json", json.dumps({"scanner": {"bucketTimezone": "Asia/Seoul"}}))
            for name in ["litellm", "models-dev", "openrouter"]:
                put(config/"cache"/f"pricing-{name}.json", json.dumps({"timestamp": int(time.time()), "data": {}}))
            connection_log(profile, 183)
        elif custom_dates_only:
            custom_date_logs(profile)
            config = profile/".config/tokscale"
        else:
            config = logs(profile,times,[12,20,14,8,16,8,10,23,18,36,499,834,44,22])
        for file, value in [("onboarding","done"),("top-bar","off"),("locale",lang)]:
            put(home/file,value)
        env = dict(os.environ, AITM_HOME=str(home), AITM_AUTO_DISCOVERY="0", AITM_TOKSCALE="1",
                   AITM_QA_BACKGROUND="1", AITM_QA_CAPTURE="1", AITM_QA_WINDOW=size,
                   HOME=str(profile), AITM_TOKSCALE_HOME=str(profile),
                   AITM_TOKSCALE_BIN=str(root/"bin/tokscale"), TOKSCALE_CONFIG_DIR=str(config),
                   AITM_LOCALE=lang, AITM_DISABLE_UPDATE_CHECK="1", TZ="Asia/Seoul",
                   CODEX_HOME=str(profile/".codex"), ORCA_DATA_DIR=str(profile/"orca"),
                   GEMINI_CLI_HOME=str(profile/"gemini"),
                   PATH=str(root/"bin")+os.pathsep+os.environ["PATH"])
        env["AITM_TEST_EVENTS"]=str(bins/"aitm-usage-events")
        pids = root/"pids"
        pids.mkdir()
        env["AITM_TEST_PIDS"] = str(pids)
        if comparison_only:
            env["AITM_TOKSCALE_BIN"] = str(bins/"tokscale")
        if package_capture:
            env.pop("AITM_QA_CAPTURE")
            env.pop("AITM_QA_WINDOW")
        if custom_dates_only or connection_only or comparison_only:
            env.update({k: "http://127.0.0.1:1" for k in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"]})
        slow=not (custom_dates_only or connection_only or comparison_only or subscriptions_only) and lang=="en" and size=="wide"
        if slow:env["AITM_TEST_SCAN_GATE"]=str(root/"allow-scan")
        output.mkdir(parents=True,exist_ok=True)
        processes=[]
        background_actions = 0
        session = str(uuid.uuid4())
        def check_foreground():
            for path in pids.iterdir():
                foreground.track(int(path.name))
            foreground.check()
        def start(name):
            proc=subprocess.Popen([bins/name],env=env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            processes.append(proc)
            foreground.track(proc.pid)
            return proc
        def loc(en,ko,de=None):
            if lang=="ko": return ko
            if lang=="de" and de is not None: return de
            return en
        def ui(action,*args):
            nonlocal background_actions
            cmd=[os.environ.get("ORCA_CLI_COMMAND") or "orca","computer",action,"--app",f"pid:{app.pid}",
                 "--session",session,*args,"--json"]
            with subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                foreground.track(proc.pid)
                try:
                    stdout, _ = proc.communicate(timeout=42)
                finally:
                    if proc.poll() is None:
                        proc.kill()
            check_foreground()
            data=json.loads(stdout)
            if not data.get("ok"):raise RuntimeError(data.get("error"))
            if action not in {"get-app-state", "wait"}:
                assert data["result"]["action"]["delivery"] == "background", data["result"]["action"]
                background_actions += 1
            return data["result"]
        def tree():
            try:
                return ui("get-app-state", "--no-screenshot")["snapshot"]["treeText"]
            except RuntimeError as error:
                if error.args[0].get("code") not in {"app_not_found", "window_not_found", "action_timeout"}:
                    raise
                return ""
        def find(pattern, occurrence=1):
            deadline=time.monotonic()+50
            while time.monotonic()<deadline:
                current=tree()
                matches=re.findall(r"^\s*(\d+) "+pattern,current,re.M)
                if len(matches) >= occurrence:return matches[occurrence-1]
                time.sleep(.2)
            raise AssertionError(f"Missing {pattern}\n{current}")
        def button(name,exact=True,occurrence=1):
            return find(r"button "+re.escape(name)+(r"\s*(?:,|$)" if exact else ""), occurrence)
        def click(name,exact=True,occurrence=1):
            ui("click","--element-index",button(name,exact,occurrence),"--no-screenshot")
        def key(key):
            ui("press-key","--key",key,"--no-screenshot")
        def export_formats():
            click(loc("Export report", "보고서 내보내기"))
            button("CSV")
            button("JSON")
            click(loc("Done", "닫기"))
        def custom_dates():
            custom = loc("Custom", "직접 선택")
            start = loc("Start date", "시작일")
            end = loc("End date", "종료일")
            apply = loc("Apply", "적용")
            invalid = loc("Enter valid start and end dates in YYYY-MM-DD format.",
                          "시작일과 종료일에 유효한 날짜를 YYYY-MM-DD 형식으로 입력하세요.")
            reversed_range = loc("The start date must be on or before the end date.",
                                 "시작일은 종료일과 같거나 그보다 이전이어야 합니다.")
            original = "2026-12-09 – 2026-12-10"
            field_role = r"text field(?: \(settable\))? "

            def field_pattern(label):
                return field_role+re.escape(label)

            def draft(label, value, state):
                assert re.search(field_pattern(label)+r",[^\n]*Value: "+re.escape(value)+r"$", state, re.M), state

            def edit(label, value):
                pattern = field_pattern(label)
                if not re.search(pattern+r",[^\n]*Value: "+re.escape(value)+r"$", tree(), re.M):
                    try:
                        ui("set-value", "--element-index", find(pattern), "--value", value, "--no-screenshot")
                    except RuntimeError as error:
                        if error.args[0].get("code") != "verification_failed":
                            raise
                        if not re.search(pattern+r",[^\n]*Value: "+re.escape(value)+r"$", tree(), re.M):
                            ui("click", "--element-index", find(pattern), "--no-screenshot")
                            ui("hotkey", "--key", "CmdOrCtrl+A", "--no-screenshot")
                            ui("type-text", "--text", value, "--no-screenshot")
                draft(label, value, tree())

            def open_original():
                click(custom)
                button(apply)
                state = report(658, original, editor=True)
                draft(start, "2026-12-09", state)
                draft(end, "2026-12-10", state)

            def report(tokens, period, editor=False, error=None):
                expect = error or str(tokens)
                ui("wait", "--text", expect)
                state = tree()
                assert f"text {period}" in state, state
                total = loc("Total tokens", "총 토큰")
                assert re.search(r"text "+re.escape(total)+r"[^\n]*\n\s*\d+ text "+str(tokens)+r"$", state, re.M), state
                assert (f"button {apply}" in state) == editor, state
                assert (invalid in state) == (error == invalid), state
                assert (reversed_range in state) == (error == reversed_range), state
                return state

            def reject_reversed():
                edit(start, "2026-12-11")
                click(apply)
                state = report(658, original, editor=True, error=reversed_range)
                draft(start, "2026-12-11", state)
                draft(end, "2026-12-10", state)
                return state

            export_formats()
            click(custom)
            edit(start, "2026-12-09")
            edit(end, "2026-12-10")
            click(apply)
            report(658, original)

            open_original()
            edit(start, "invalid")
            click(apply)
            state = report(658, original, editor=True, error=invalid)
            draft(start, "invalid", state)
            capture("date-invalid")
            reject_reversed()
            capture("date-reversed")
            click(loc("Done", "닫기"))
            report(658, original)
            capture("date-dismissed")

            explorer = loc("Session Explorer", "세션 탐색기")
            agents = loc("Agents", "에이전트")
            for label in [loc("Filter · Client", "필터 · 클라이언트"), agents, explorer]:
                open_original()
                reject_reversed()
                click(label)
                if label == explorer:
                    click(loc("Usage", "사용량"))
                report(658, original)
                if label == agents:
                    click(loc("Overview", "개요"))

            open_original()
            reject_reversed()
            ui("click", "--element-index", find(field_pattern(start)), "--no-screenshot")
            key("Escape")
            report(658, original)
            open_original()
            reject_reversed()
            edit(start, "2026-12-10")
            click(apply)
            report(396, "2026-12-10 – 2026-12-10")
            capture("date-corrected")
            print(f"Passed custom dates in {lang} at {size}, including Done, Escape, filter/screen navigation and same-day correction.")

        def capture(name):
            dst=output/f"{lang}-{size}-{name}.png"
            if package_capture:
                shot = ui("get-app-state")["screenshot"]["path"]
                shutil.copyfile(shot, dst)
                print(dst, flush=True)
                return
            shot=home/"capture.png"
            shot.unlink(missing_ok=True)
            request=home/"capture.request"
            deadline=time.monotonic()+75
            # A covered window can temporarily have no drawable. Ask for a
            # fresh native frame if the request was consumed without an image.
            while not shot.exists() and time.monotonic()<deadline:
                if app.poll() is not None:raise RuntimeError("Desktop exited before capture")
                if not request.exists():request.touch()
                time.sleep(.4)
            if not shot.exists():raise RuntimeError("Native Metal capture unavailable")
            shutil.copyfile(shot,dst)
            print(dst,flush=True)
        def compare_models():
            compare = loc("Compare previous", "이전 기간 비교")
            hide = loc("Hide comparison", "비교 숨기기")
            change = loc("Token change", "토큰 증감")
            prior = loc("Previous only", "이전 기간에만 있음")

            def enter(field, value):
                applied = field + r"[^\n]*Value: " + re.escape(value) + r"$"
                if re.search(applied, tree(), re.M):
                    return
                try:
                    ui("set-value", "--element-index", find(field), "--value", value, "--no-screenshot")
                except RuntimeError as error:
                    if error.args[0].get("code") != "verification_failed":
                        raise
                    if not re.search(applied, tree(), re.M):
                        ui("click", "--element-index", find(field), "--no-screenshot")
                        ui("hotkey", "--key", "cmd+a", "--no-screenshot")
                        ui("type-text", "--text", value, "--no-screenshot")
                find(applied)

            def set_dates(first, last):
                click(loc("Custom", "직접 선택"))
                for label, value in [(loc("Start date", "시작일"), first), (loc("End date", "종료일"), last)]:
                    enter(r"text field(?: \(settable\))? " + re.escape(label), value)
                click(loc("Apply", "적용"))
                find(r"text " + re.escape(f"{first} – {last}") + "$")

            def has_text(label):
                find(r"text " + re.escape(label) + "$")

            def evidence(name):
                (output/f"{lang}-{size}-{name}.txt").write_text(tree(), encoding="utf-8")
                capture(name)

            click(loc("Models", "모델"))
            export_formats()
            set_dates("2026-12-10", "2026-12-11")
            has_text("330")
            button(compare)
            evidence("selected-period")
            if not package_capture and size == "compact":
                key("c")
                button(hide)
                print("The C keyboard shortcut opened the comparison.", flush=True)
            else:
                click(compare)
            button(hide)
            export_formats()
            has_text("2026-12-10 – 2026-12-11")
            has_text("2026-12-08 – 2026-12-09")
            for text in ["330", "300", "+30"]:
                has_text(text)
            for model, value in [("gpt-5", "+80"), ("gpt-5-mini", "-130"), ("gpt-5-nano", "+80")]:
                button(f"{model} · openai · {change} {value}")
            evidence("baseline-comparison")
            print("One toggle gave 330 versus 300 (+30) and +80, -130, +80 with zero date edits or manual calculations after activation.")

            set_dates("2026-12-13", "2026-12-13")
            has_text("2026-12-12 – 2026-12-12")
            for text in ["75", "72", "+3"]:
                has_text(text)
            legacy = f"gpt-5-legacy · openai · {prior} · {change} -40"
            button(legacy)
            button(f"qa-shared-model · unknown · {change} +18")
            evidence("prior-only")
            click(legacy)
            has_text("2026-12-12 – 2026-12-12")
            click(loc("Back", "뒤로"))
            button(legacy)
            click(loc("Filter · Client", "필터 · 클라이언트"))
            click("Claude Code")
            click(loc("Done", "닫기"))
            for text in ["30", "12", "+18"]:
                has_text(text)
            assert legacy not in tree()
            click("Claude Code  ×")
            has_text("+3")
            click(loc("Filter · Provider", "필터 · 공급자"))
            click("openai")
            click(loc("Done", "닫기"))
            for text in ["45", "60", "-15"]:
                has_text(text)
            assert f"qa-shared-model · unknown · {change}" not in tree()
            click(loc("Filter · Model", "필터 · 모델"))
            click("qa-shared-model · openai")
            click(loc("Done", "닫기"))
            # All three values can already appear in the unfiltered model rows.
            # Wait for the applied filter before checking the recalculated results.
            button("qa-shared-model · openai  ×")
            for text in ["45", "20", "+25"]:
                has_text(text)
            assert legacy not in tree()
            evidence("filtered-comparison")
            click("qa-shared-model · openai  ×")
            has_text("-15")

            search = r"text field(?: \(settable\))? " + re.escape(loc("Search usage", "사용량 검색"))
            enter(search, "gpt-5-legacy")
            has_text("-40")
            button(legacy)
            assert f"qa-shared-model · openai · {change}" not in tree()
            ui("hotkey", "--key", "cmd+k", "--no-screenshot")
            ui("hotkey", "--key", "cmd+a", "--no-screenshot")
            key("Backspace")
            has_text("-15")
            set_dates("2026-12-03", "2026-12-03")
            has_text(loc("No token counts observed in either period. Undated records are excluded.",
                         "두 기간에 관측된 토큰 수가 없습니다. 날짜 미상 기록은 제외됩니다."))
            evidence("empty-comparison")
            click(loc("All", "전체"))
            has_text(loc("Choose a period with a start and end date to compare.",
                         "이전 기간과 비교하려면 시작일과 종료일이 있는 기간을 선택하세요."))
            click(hide)
            button(compare)
            print("Prior-only drill-down, client/provider/model and search recalculation, bounded empty, All, and comparison dismissal passed.")
        def connection(daemon):
            waiting = loc("Local collector disconnected · Reconnecting", "로컬 수집기 연결 끊김 · 다시 연결하는 중")
            no_report = loc("No report yet.", "아직 수집 결과가 없습니다.")
            last_report = loc("Showing the last report.", "마지막 수집 결과입니다.")
            failed = loc("Collection failed · select Recollect to retry", "수집 실패 · 새로 수집으로 다시 시도하세요")
            restart = loc("Restart collector", "수집기 재시작")
            refresh = loc("Recollect", "새로 수집")
            total = loc("Total tokens", "총 토큰")
            stamp = re.compile(r"^\s*\d+ text (\d{2}:\d{2}:\d{2}\s+·\s+Asia/Seoul)$", re.M)

            def read_report(state, tokens):
                assert re.search(r"text "+re.escape(total)+r"\n\s*\d+ text "+str(tokens)+r"$", state, re.M), state
                return stamp.search(state)[1]

            def evidence(label, state):
                filtered = [line for line in state.splitlines() if any(
                    text in line for text in [waiting, failed, restart, refresh, total, "Asia/Seoul"]
                ) or re.search(r"text (?:183|287|311)$", line)]
                (output/f"{lang}-{size}-{label}.txt").write_text("\n".join(filtered)+"\n", encoding="utf-8")
                capture(label)

            def outage(message):
                ui("wait", "--text", message, "--timeout", "20000")
                ui("wait", "--text", waiting, "--timeout", "20000")
                state = tree()
                assert "Doctor" in state and f"button {restart}" not in state and failed not in state, state
                assert state.count(waiting) == 1, state
                counts = loc("Running and response counts unavailable", "실행 중·응답 필요 건수 확인 불가")
                assert state.count(counts) == 1, state
                assert any("button" in line and refresh in line and "disabled" in line.lower()
                           for line in state.splitlines()), state
                return state

            def report(tokens):
                try:
                    ui("wait", "--text", f"text {tokens}", "--timeout", "25000")
                except RuntimeError as err:
                    raise AssertionError(f"Expected {tokens} tokens:\n{tree()}") from err
                ui("wait", "--enabled", refresh)
                state = tree()
                assert restart not in state and waiting not in state and failed not in state, state
                return read_report(state, tokens), state

            state = outage(no_report)
            assert stamp.search(state) is None and total not in state, state
            evidence("outage-empty", state)
            daemon.send_signal(signal.SIGCONT)
            first, state = report(183)
            evidence("before", state)
            daemon.send_signal(signal.SIGSTOP)
            connection_log(profile, 104)
            state = outage(last_report)
            assert read_report(state, 183) == first, state
            evidence("outage-retained", state)
            daemon.kill()
            daemon.wait(timeout=10)
            replacement = start("aitm-daemon")
            recovered, state = report(287)
            assert replacement.poll() is None and recovered != first, state
            evidence("recovered", state)

            failure = home/"fail-event-scan"
            failure.touch()
            click(refresh)
            ui("wait", "--text", failed, "--timeout", "20000")
            ui("wait", "--enabled", refresh)
            state = tree()
            assert waiting not in state and restart not in state, state
            assert read_report(state, 287) == recovered, state
            evidence("connected-scan-failed", state)
            failure.unlink()
            connection_log(profile, 24)
            click(refresh)
            retried, state = report(311)
            assert retried != recovered, state
            evidence("retried", state)
            print(f"Passed Usage in {lang} at {size}: 183 ({first}) → 287 ({recovered}) automatically, "
                  f"then 311 ({retried}) via Recollect after a connected scan failure.")
        try:
            daemon = start("aitm-daemon")
            deadline=time.monotonic()+30
            while not (home/"aitm.sock").exists() and time.monotonic()<deadline:time.sleep(.1)
            msg={"key":(home/"ipc.key").read_text(),"request":{"op":"inventory","report":{
                "source":"Codex","observer":"local-discovery","service":"Codex","evidence":"Fixture",
                "epoch":int(time.time()*1000),"complete":True,"rows":[{"id":THREAD,"state":"working","label":"Console tests"}]}}}
            with socket.socket(socket.AF_UNIX) as s:
                s.connect(str(home/"aitm.sock"));s.sendall(json.dumps(msg).encode()+b"\n")
                assert not json.loads(s.makefile("rb").readline()).get("error")
            if connection_only:
                daemon.send_signal(signal.SIGSTOP)
            app=start("aitm-desktop")
            click(loc("Usage","사용량","Nutzung"))
            if subscriptions_only:
                click(loc("Subscriptions","구독","Abos"))
                click(loc("Refresh all limits","모든 한도 새로고침","Alle Limits aktualisieren"))
                ui("wait","--text","58,980.14","--timeout","25000")
                ui("wait","--text","SuperGrok","--timeout","25000")
                ui("wait","--text","Premium","--timeout","25000")
                capture("subscriptions-top")
                # Target the provider list in the split layout or the single compact column.
                list_x = {"compact":"400", "medium":"1040", "wide":"1160"}[size]
                ui("scroll", "--x", list_x, "--y", "350", "--direction", "down", "--pages", "3", "--no-screenshot")
                capture("subscriptions-mid")
                ui("scroll", "--x", list_x, "--y", "350", "--direction", "down", "--pages", "8", "--no-screenshot")
                capture("subscriptions-bottom")
                print(f"Passed subscriptions visual capture in {lang} at {size} (5 providers + extra credits).", flush=True)
                return
            if comparison_only:
                compare_models()
                return
            if connection_only:
                connection(daemon)
                return
            if custom_dates_only:
                custom_dates()
                return
            if slow:
                ui("wait","--text","Reading local usage history")
                click("Models")
                click("Custom")
                button("Apply")
                (root/"allow-scan").touch()
                click("Done")
                click("Overview")
            export_formats()
            back = loc("Back", "뒤로")
            assert f"button {back}\n" not in tree()
            capture("overview")
            click(spike+" · ",False)
            find("button "+re.escape(loc("Group by · 24-hour profile","그룹 기준 · 24시간 프로필")))
            button(back)
            capture("hourly")
            click(spike+" 16:00",False)
            click("gpt-5 · openai · codex")
            click(THREAD+" · codex")
            button(loc("Open in Session Explorer","세션 탐색기에서 열기"))
            ui("wait","--text",loc("Selected period totals","선택 기간 합계"))
            capture("detail")
            key("Escape")
            button(THREAD+" · codex")
            # Start at the current view's keyboard search, then select a row without a pointer.
            ui("hotkey","--key","cmd+k","--no-screenshot")
            key("Down");key("Return")
            click(loc("Open in Session Explorer","세션 탐색기에서 열기"))
            ui("wait","--text",loc("Session Detail","세션 상세"))
            click(loc("Usage","사용량"))
            click(loc("Close","닫기"))
            # Restore the three drilldown levels, including the original period and filters.
            for _ in range(3):
                click(loc("Back","뒤로"))
            button(spike+" · ",False)
            assert f"button {back}\n" not in tree()
            if size=="wide":
                click("Claude Code")
                click("design-review · claude")
                ui("wait","--text",loc("No matching session was observed in AITM.",
                                      "AITM에서 일치하는 세션을 확인할 수 없습니다."))
                button(loc("Copy ID","ID 복사"))
                click(loc("Close","닫기"))
                click(loc("Back","뒤로"))
            # Keep the original list, metric and Back path available in all three
            # report views, including the compact layout and category legend.
            def report_mode(mode):
                toggle = r"toggle button .*?" + mode + r", Value: "
                ui("click", "--element-index", find(toggle+"0"), "--no-screenshot")
                export_formats()
                find(toggle+"1")
            report_mode("3D")
            click(loc("View angle", "시점"))
            button(loc("Top","상단"))
            capture("overview-skyline")
            click(loc("Models","모델"))
            report_mode("3D")
            find(r"button #1 · ")
            click(loc("Cost (USD)","비용 (USD)"))
            find(r"button #1 · .*?" + re.escape(loc("Cost (USD)","비용 (USD)")))
            capture("models-skyline")
            click(loc("Agents","에이전트"))
            report_mode("3D")
            find(r"button #1 · ")
            capture("agents-skyline")
            click("#1 · ",False)
            button(loc("Token breakdown","토큰 내역"))
            click(back)
            find(r"toggle button .*?3D, Value: 1")
            find(r"button #1 · .*?" + re.escape(loc("Cost (USD)","비용 (USD)")))
            click(back)
            report_mode("2D")
            click(loc("Activity","활동"))
            ui("wait","--text",loc("Active days","활동일"))
            export_formats()
            capture("activity")
            click(loc("Subscriptions","구독"))
            click(loc("Refresh Codex","Codex 새로고침"))
            click(loc("Details (2)","상세 (2)"))
            click(loc("Refresh Claude","Claude 새로고침"))
            ui("wait","--text","Opus")
            capture("subscriptions")
        finally:
            for proc in reversed(processes):
                if proc.poll() is None:
                    proc.terminate()
                    proc.send_signal(signal.SIGCONT)
                    proc.wait(timeout=12)
            check_foreground()
            print(f"Background actions: {background_actions}/{background_actions}.", flush=True)


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir",type=Path,default=ROOT/"target/debug")
    parser.add_argument("--captures",type=Path,required=True)
    parser.add_argument("--locale",choices=["en","ko","de"],default="en")
    parser.add_argument("--size",choices=["wide","medium","compact"],default="wide")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--custom-dates-only", action="store_true", help="Test date validation and dismissal against Seoul day boundaries")
    mode.add_argument("--connection-only", action="store_true", help="Test held collector IPC, automatic recovery and a connected scan failure")
    mode.add_argument("--comparison-only", action="store_true", help="Compare two periods with the same filters and search")
    mode.add_argument("--subscriptions-only", action="store_true", help="Check all 5 subscription providers and capture top/lower Retina views")
    parser.add_argument("--package-capture", action="store_true", help="Capture the background window of a packaged desktop")
    args=parser.parse_args()
    journey(args.bin_dir.resolve(),args.captures.resolve(),args.locale,args.size,args.custom_dates_only,
            args.connection_only,args.comparison_only,args.package_capture,args.subscriptions_only)
