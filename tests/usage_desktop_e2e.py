"""Drive the native Usage dashboard against private fixture data on macOS."""
import argparse
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from usage_dashboard import logs, put, ROOT, THREAD


def fake_clients(root, bins):
    root.mkdir()
    def executable(name, code):
        path = root/name
        put(path, f"#!{sys.executable}\n" + code)
        path.chmod(0o755)
    executable("codex", """import sys,json,time
assert sys.argv[1:] == ['app-server']
now=int(time.time())
for line in sys.stdin:
    r=json.loads(line)
    if r['method']=='initialized':continue
    if r['method']=='initialize':out={}
    elif r['method']=='account/read':
        assert r['params']=={'refreshToken':False}
        out={'account':{'type':'chatgpt','email':'fixture@example.test','planType':'plus'}}
    elif r['method']=='account/rateLimits/read':
        out={'rateLimits':{'limitId':'codex','primary':{'windowDurationMins':300,'usedPercent':26,'resetsAt':now+7200},'secondary':{'windowDurationMins':10080,'usedPercent':61,'resetsAt':now+172800}},'rateLimitResetCredits':{'availableCount':2,'credits':[{'status':'available','resetType':'codexRateLimits','expiresAt':now+432000},{'status':'available','resetType':'codexRateLimits','expiresAt':None}]}}
    else: raise RuntimeError('unexpected method')
    print(json.dumps({'id':r['id'],'result':out}),flush=True)
""")
    executable("claude", """import json,sys
assert sys.argv[1:]==['auth','status']
print(json.dumps({'loggedIn':True,'authMethod':'claude.ai','email':'fixture@example.test','orgId':'demo'}))
""")
    executable("tokscale", """import os,sys,json,time,pathlib,datetime
if sys.argv[1:]==['--version']:print('tokscale 4.23.1')
else:
    assert sys.argv[1:]==['usage','--json']
    v=json.loads((pathlib.Path(os.environ['TOKSCALE_CONFIG_DIR'])/'settings.json').read_text())
    assert len(v['usage']['disabledProviders'])==14 and 'claude' not in v['usage']['disabledProviders']
    print(json.dumps([{'provider':'Claude','plan':'Max','freshness':{'fetched_at':int(time.time()),'stale':False},'metrics':[{'label':'Session','used_percent':18},{'label':'Opus','used_percent':49}]}]))
""")
    executable("aitm-usage-events", """import os,sys,time,pathlib
gate=os.environ.get('AITM_TEST_SCAN_GATE')
if gate:
    while not pathlib.Path(gate).exists():time.sleep(.1)
binary=os.environ['AITM_TEST_EVENTS']
os.execv(binary,[binary])
""")


def journey(bins, output, lang, size):
    with tempfile.TemporaryDirectory(prefix="aitm-usage-ui-") as tmp:
        root = Path(tmp)
        home = root/"data"
        profile = root/"profile"
        fake_clients(root/"bin", bins)
        today = datetime.now(timezone.utc).replace(hour=3, minute=25, second=0, microsecond=0)
        days = [190, 124, 91, 52, 15, 7, 6, 5, 4, 3, 2, 2, 1, 0]
        times = [(today-timedelta(days=d)+timedelta(hours=int(i==11)*4)).isoformat() for i,d in enumerate(days)]
        spike = (today-timedelta(days=2)).date().isoformat()
        config = logs(profile,times,[12,20,14,8,16,8,10,23,18,36,499,834,44,22])
        for file, value in [("onboarding","done"),("top-bar","off"),("locale",lang)]:
            put(home/file,value)
        env = dict(os.environ, AITM_HOME=str(home), AITM_AUTO_DISCOVERY="0", AITM_TOKSCALE="1",
                   AITM_QA_CAPTURE="1", AITM_QA_WINDOW=size, AITM_TOKSCALE_HOME=str(profile),
                   AITM_TOKSCALE_BIN=str(root/"bin/tokscale"), TOKSCALE_CONFIG_DIR=str(config),
                   AITM_LOCALE=lang, AITM_DISABLE_UPDATE_CHECK="1", TZ="Asia/Seoul",
                   PATH=str(root/"bin")+os.pathsep+os.environ["PATH"])
        env["AITM_TEST_EVENTS"]=str(bins/"aitm-usage-events")
        slow=lang=="en" and size=="wide"
        if slow:env["AITM_TEST_SCAN_GATE"]=str(root/"allow-scan")
        output.mkdir(parents=True,exist_ok=True)
        processes=[]
        def start(name):
            proc=subprocess.Popen([bins/name],env=env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            processes.append(proc)
            return proc
        def loc(en,ko):return en if lang=="en" else ko
        def ui(action,*args):
            cmd=[os.environ.get("ORCA_CLI_COMMAND") or "orca","computer",action,"--app",f"pid:{app.pid}",*args,"--json"]
            result=subprocess.run(cmd,capture_output=True,timeout=42)
            data=json.loads(result.stdout)
            if not data.get("ok"):raise RuntimeError(data.get("error"))
            return data["result"]
        def tree():
            try:return ui("get-app-state","--no-screenshot")["snapshot"]["treeText"]
            except RuntimeError:return ""
        def find(pattern):
            deadline=time.monotonic()+50
            while time.monotonic()<deadline:
                current=tree()
                match=re.search(r"^\s*(\d+) "+pattern,current,re.M)
                if match:return match[1]
                time.sleep(.2)
            raise AssertionError(f"Missing {pattern}\n{current}")
        def button(name,exact=True):
            return find(r"button "+re.escape(name)+(r"\s*(?:,|$)" if exact else ""))
        def click(name,exact=True):
            ui("click","--element-index",button(name,exact),"--no-screenshot")
        def key(key):
            ui("press-key","--key",key,"--no-screenshot")
        def capture(name):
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
            dst=output/f"{lang}-{size}-{name}.png"
            shutil.copyfile(shot,dst)
            print(dst,flush=True)
        try:
            start("aitm-daemon")
            deadline=time.monotonic()+30
            while not (home/"aitm.sock").exists() and time.monotonic()<deadline:time.sleep(.1)
            msg={"key":(home/"ipc.key").read_text(),"request":{"op":"inventory","report":{
                "source":"Codex","observer":"local-discovery","service":"Codex","evidence":"Fixture",
                "epoch":int(time.time()*1000),"complete":True,"rows":[{"id":THREAD,"state":"working","label":"Console tests"}]}}}
            with socket.socket(socket.AF_UNIX) as s:
                s.connect(str(home/"aitm.sock"));s.sendall(json.dumps(msg).encode()+b"\n")
                assert not json.loads(s.makefile("rb").readline()).get("error")
            app=start("aitm-desktop")
            click(loc("Usage","사용량"))
            if slow:
                ui("wait","--text","Reading local usage history")
                click("Models")
                click("Custom")
                button("Apply")
                (root/"allow-scan").touch()
                click("Done")
                click("Overview")
            button("CSV")
            capture("overview")
            click(spike+" · ",False)
            find("button "+re.escape(loc("24-hour profile","24시간 프로필")))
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
            if size=="wide":
                click("Claude Code")
                click("design-review · claude")
                ui("wait","--text",loc("No matching session was observed in AITM.",
                                      "AITM에서 일치하는 세션을 확인할 수 없습니다."))
                button(loc("Copy ID","ID 복사"))
                click(loc("Close","닫기"))
                click(loc("Back","뒤로"))
            click(loc("Activity","활동"))
            ui("wait","--text",loc("Active days","활동일"))
            button("CSV")
            capture("activity")
            click(loc("Subscriptions","구독"))
            click(loc("Check OpenAI · Codex","확인 OpenAI · Codex"))
            click(loc("Details (2)","상세 (2)"))
            click(loc("Check Claude","확인 Claude"))
            ui("wait","--text","Opus")
            capture("subscriptions")
        finally:
            for proc in reversed(processes):
                if proc.poll() is None:
                    proc.terminate();proc.wait(timeout=12)


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir",type=Path,default=ROOT/"target/debug")
    parser.add_argument("--captures",type=Path,required=True)
    parser.add_argument("--locale",choices=["en","ko"],default="en")
    parser.add_argument("--size",choices=["wide","medium","compact"],default="wide")
    args=parser.parse_args()
    journey(args.bin_dir.resolve(),args.captures.resolve(),args.locale,args.size)
