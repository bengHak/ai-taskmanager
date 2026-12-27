"""Non-activating Metal/AX journey. No live provider, login, approvals or chat access."""
from contextlib import closing
import argparse
import ctypes
import datetime as dt
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import time
from macos_background import ForegroundCheck

ROOT = Path(__file__).resolve().parents[1]
FAKE = r'''#!/usr/bin/env python3
import json, sys, pathlib
args=sys.argv[1:]
home=pathlib.Path(__file__).parent
data=json.loads((home/"records.json").read_text())
if (home/"offline").exists():sys.exit(1)
name=args[args.index("--bot")+1] if "--bot" in args else ""
if args[:2]==["agent","list"]:out={"agents":[]}
elif args[:2]==["bot","list"]:out={"bots":data["bots"]}
elif args[:3]==["bot","chats","open"]:
    with (home/"calls.jsonl").open("a") as log:print(json.dumps(args),file=log)
    if (home/"deny").exists():sys.exit(1)
    out={}
elif args[:2]==["bot","chats"]:out={"chats":[{"id":"chat-"+name,"closed":False,"lastSaid":"private-test-marker"}]}
elif args[:3]==["bot","item","list"]:out={"botId":name,"items":data[name]["items"]}
elif args[:3]==["bot","work","list"]:out={"items":data[name]["work"]}
elif args[:2]==["orchestration","worker-show"]:
    k=args[args.index("--dispatch")+1]
    out={"dispatch":{"id":k,"taskId":"qa-task-"+k,"runId":"qa-run-"+k},"worker":{"effects":[{"kind":"terminal","sessionId":"qa-"+k}]}}
else:sys.exit(2)
print(json.dumps({"ok":True,"result":out}))
'''

def seed(home, now):
    exe = home / "orca"
    exe.write_text(FAKE)
    exe.chmod(0o700)
    data = {"bots":[]}
    for i, name in enumerate(["Atlas","Iris","Orbit","Nova","Echo","Pico","Delta","Sage"]):
        data["bots"].append({"id":name,"name":name})
        info = data[name] = {"items":[], "work":[]}
        for j, title in enumerate([
            "릴리스 후보 회귀 테스트", "아이콘 변경 확인", "문서 링크 검증", "색상 대비 점검",
            "로컬 캐시 최적화", "빌드 결과 검토", "번역 누락 점검", "단축키 설정 검증",
        ]):
            stamp = now - (i * 63 + j * 970 + 120) * 1000
            state = "done" if j else ["in_progress","needs_you","in_progress","in_progress","waiting","needs_you","in_progress","done"][i]
            if i == 0 and j == 1:
                state = "in_progress"
            task = dict(uid=f"{name}-{j}",owner={"botId":name},number=100+i*10+j,
                        title=["릴리스 후보 회귀 테스트","아이콘 변경 확인","문서 링크 검증","색상 대비 점검","로컬 캐시 최적화","빌드 결과 검토","번역 누락 점검","단축키 설정 검증"][(i+j)%8],
                        status=state,version=7,createdAt=stamp-600000,lastActivityAt=stamp,
                        chat={"id":"chat-"+name},links=[],description="private-test-marker")
            if state=="done":
                task["closedAt"]=stamp
            if i==2 and not j:
                task["madeBy"]={"botId":"Atlas"}
            if not i and not j:
                for k in range(2):
                    worker=dict(dispatchId=f"test-{k}",state="working",startedAt=stamp-30000*(k+1))
                    info["work"].append(worker)
                    task["links"].append(dict(kind="dispatch",ref=worker["dispatchId"],state="working"))
            info["items"].append(task)
    (home/"records.json").write_text(json.dumps(data))
    for i, folder in enumerate([home/".hermes",home/".hermes/profiles/studio"]):
        (folder/"cron").mkdir(parents=True)
        with closing(sqlite3.connect(folder/"state.db")) as db, db:
            db.executescript("""CREATE TABLE sessions(id TEXT,source TEXT,started_at REAL,ended_at REAL,input_tokens INTEGER,output_tokens INTEGER,estimated_cost_usd REAL,actual_cost_usd REAL,parent_session_id TEXT);
            CREATE TABLE session_turn_leases(conversation_id TEXT,expires_at REAL);
            CREATE TABLE async_delegations(delegation_id TEXT,parent_session_id TEXT,state TEXT,dispatched_at REAL,completed_at REAL);
            CREATE TABLE resumable_subagents(record_json TEXT);""")
            db.execute("INSERT INTO sessions VALUES('qa-chat','cli',?,null,980,230,.04,null,null)", (now/1000-700,))
            db.execute("INSERT INTO session_turn_leases VALUES('qa-chat',?)", (now/1000+3600,))
            if not i:
                db.execute("INSERT INTO async_delegations VALUES('qa-delegate','qa-chat','running',?,null)",(now/1000-440,))
            for n in range(3 if i else 90):
                end=now/1000-n*3600-20-100*i
                sid=dt.datetime.fromtimestamp(end).strftime("cron_daily_%Y%m%d_%H%M%S")
                db.execute("INSERT INTO sessions VALUES(?,'cron',?,?,1200,350,.013,?,null)",(sid,end-37,end,None if n%2 else .009))
            if i:
                db.execute("CREATE TABLE session_admissions(seq INTEGER,principal_id TEXT,target_session_id TEXT,request_id TEXT)")
                sid=db.execute("SELECT id FROM sessions WHERE source='cron' ORDER BY ended_at DESC LIMIT 1").fetchone()[0]
                db.execute("INSERT INTO session_admissions VALUES(1,'cron-owner',?,'cron:daily:linked')",(sid,))
        jobs=[dict(id="daily",name="제품 지표 요약" if not i else "접근성 일일 점검",enabled=True,next_run_at=dt.datetime.fromtimestamp(now/1000+3600,dt.timezone.utc).isoformat())]
        if i:
            jobs.append(dict(id="backup",name="주간 백업",enabled=True,next_run_at=jobs[0]["next_run_at"]))
            with closing(sqlite3.connect(folder/"cron/executions.db")) as ledger, ledger:
                ledger.execute("CREATE TABLE executions(id TEXT PRIMARY KEY,job_id TEXT,status TEXT,started_at REAL,finished_at REAL,claimed_at REAL)")
                for run, job, status, delay in [("linked","daily","completed",120),("unlinked","daily","failed",160),("backup-1","backup","completed",220)]:
                    end=now/1000-delay
                    ledger.execute("INSERT INTO executions VALUES(?,?,?,?,?,?)",(run,job,status,end-37,end,end-40))
        (folder/"cron/jobs.json").write_text(json.dumps({"jobs":jobs}))
    return exe

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--bin-dir",type=Path,default=ROOT/"target/debug")
    parser.add_argument("--captures",type=Path,required=True)
    parser.add_argument("--window",default="medium")
    parser.add_argument("--before",action="store_true")
    parser.add_argument("--locale",default="ko")
    parser.add_argument("--reconnect",action="store_true")
    args=parser.parse_args()
    args.captures.mkdir(parents=True,exist_ok=True)
    bins=args.bin_dir.resolve()
    assert b"AITM_QA_BACKGROUND" in (bins/"aitm-desktop").read_bytes()
    with tempfile.TemporaryDirectory(prefix="aitm-bot-") as temp, ForegroundCheck() as focus:
        home=Path(temp)
        data=home/"data"
        data.mkdir()
        (data/"top-bar").write_text("off")
        for key in ["show-timeline","onboarding"]:
            (data/key).touch()
        now=int(time.time()*1000)
        exe=seed(home,now)
        env=dict(os.environ,HOME=temp,AITM_HOME=str(data),AITM_AUTO_DISCOVERY="0",
                 AITM_QA_BACKGROUND="1",AITM_QA_CAPTURE="1",AITM_DISABLE_UPDATE_CHECK="1",
                 AITM_QA_WINDOW=args.window,AITM_LOCALE=args.locale,HERMES_HOME=str(home/".hermes"),
                 ORCA_CLI_COMMAND=str(exe),ORCA_DATA_DIR=str(home/"orca-data"),CODEX_HOME=str(home/"codex"))
        procs=[]
        def start(name):
            p=subprocess.Popen([bins/name],env=env,stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL)
            procs.append(p)
            focus.track(p.pid)
            return p
        def wait(check):
            deadline=time.monotonic()+60
            while time.monotonic()<deadline:
                assert all(p.poll() is None for p in procs), [(Path(p.args[0]).name,p.poll()) for p in procs]
                focus.check()
                if check():return
                time.sleep(.15)
            raise AssertionError("timed out")
        def action(key):
            if args.window=="compact":
                key={"bots-history-1":"bots-lane-0","bots-history-0":"bots-lane-1","bots-review":"bots-lane-0"}.get(key,key)
            if key.startswith(("bots-platform-", "bots-card-", "bots-next", "bots-clear")):
                if "bots-platform-0" not in labels():
                    action("display")
            if key=="display":
                wait(lambda:"bots-filter" in labels())
                opening="bots-platform-0" not in labels()
            def press():
                with closing(focus.accessibility.elements(desktop.pid)) as items:
                    for ident,elem in items:
                        if ident==key:
                            focus.accessibility.press(elem)
                            return True
            try:wait(press)
            except AssertionError:
                print("missing",key,[i for i,_ in focus.accessibility.elements(desktop.pid) if i.startswith(("bot","view-"))])
                raise
            if key=="display":
                def menu_ready():
                    ids=labels()
                    return "bots-filter" in ids and ("bots-platform-0" in ids)==opening
                wait(menu_ready)
            else:
                time.sleep(.4)
            if key.startswith(("bots-platform-", "bots-card-", "bots-clear")) and "bots-platform-0" in labels():
                action("display")
        def labels():
            result={}
            ax=focus.accessibility
            with closing(ax.elements(desktop.pid)) as items:
                for key, elem in items:
                    if not key.startswith("bots-"):continue
                    for attr in ("AXTitle","AXDescription"):
                        with ax.attribute(elem,attr) as raw:
                            buf=ctypes.create_string_buffer(2048)
                            if raw and ax.cf.CFStringGetCString(raw,buf,len(buf),0x08000100) and buf.value:
                                result[key]=buf.value.decode()
                                break
            return result
        def choose(lane, text):
            if f"bots-lane-{lane}" in labels():
                action(f"bots-lane-{lane}")
            def matching():
                return [k for k,v in labels().items() if k.startswith(f"bots-row-{lane}-") and text in v]
            wait(matching)
            action(matching()[0])
        def delegation(scope, expected):
            if args.window=="compact":action("bots-lane-1")
            capture("04-"+scope)
            action("display")
            wait(lambda:"bots-close" not in labels() and "bots-card-2" in labels())
            controls=labels()
            matches=[k for k,v in controls.items() if k.startswith("bots-row-") and "Atlas → Orbit" in v]
            assert len(matches)==1,controls
            label=controls[matches[0]]
            assert "문서 링크 검증" in label and "Orbit → Atlas" not in label,label
            if args.locale=="ko":
                assert expected in label,label
                expected_counts=(9,8) if args.window=="compact" else (3,1)
                for index,n in zip([0,2],expected_counts):
                    assert f"관련 작업 {n}건" in controls[f"bots-card-{index}"],controls
            print(scope,label,controls["bots-card-0"],controls["bots-card-2"],flush=True)
            action("display")
            action(matches[0])
            capture("04-"+scope+"-detail")
            if scope=="atlas":
                action("bots-open")
                wait(lambda:len(calls.read_text().splitlines())==3)
                opened=json.loads(calls.read_text().splitlines()[-1])
                assert opened==["bot","chats","open","chat-Orbit","--bot","Orbit","--focus","--environment","local","--json"]
                print("Sent delegation resolves to receiver in test CLI",opened,flush=True)
            action("bots-close")
        def capture(name):
            time.sleep(.35)
            file=data/"capture.png"
            file.unlink(missing_ok=True)
            (data/"capture.request").touch()
            wait(file.exists)
            shutil.copyfile(file,args.captures/(name+".png"))
            print("Captured",name,flush=True)
        try:
            start("aitm-daemon")
            wait((data/"ipc.key").exists)
            events=[]
            for i,src in enumerate(["Codex","Hermes","Claude Code","Codex"]):
                events.append(json.dumps(dict(schema_version=1,event_id=f"qa-{i}",source_id=src,session_id=f"qa-{i}",observer_id="fixture",epoch=1,seq=i+1,observed_at=dt.datetime.fromtimestamp(now/1000-35*i,dt.timezone.utc).isoformat(),evidence="fixture",kind="agent.state",payload={"state":"working"})))
            subprocess.run([bins/"aitm","replay"],input="\n".join(events)+"\n",text=True,env=env,check=True,stdout=subprocess.DEVNULL)
            desktop=start("aitm-desktop")
            wait(lambda:any(key=="view-bots" for key,_ in focus.accessibility.elements(desktop.pid)))
            capture("00-project")
            if args.before:return
            action("view-bots")
            wait(lambda:len(list(data.glob("bots-v*.json")))==2)
            time.sleep(.7)
            assert all("private-test-marker" not in p.read_text() for p in data.glob("bots-v*.json"))
            hermes=json.loads(next(data.glob("bots-v1-Hermes*.json")).read_text())
            records={(b["id"],t["id"]):t["runs"] for b in hermes["bots"] for t in b["tasks"] if t["kind"]=="Cron"}
            for key,counts in [(("default","cron/daily"),(0,90,0)),(("studio","cron/daily"),(2,2,1)),(("studio","cron/backup"),(1,0,0))]:
                runs=records[key]
                ledger=[r for r in runs if r["id"].startswith("execution/")]
                sessions=[r for r in runs if r["id"].startswith("session/")]
                actual=(len(ledger),len(sessions),sum(r["session"] is not None for r in ledger))
                assert actual==counts and len(runs)==sum(counts[:2])
                assert all(r["state"]=="Ended" and not r["run_id"] for r in sessions)
                assert len(set(r["run_id"] for r in ledger))==len(ledger)
                print("Ledger / unconfirmed sessions / linked sessions",key,actual,flush=True)
            capture("01-board")
            wait(lambda:"70" in labels().get("bots-total" if args.window=="compact" else "bots-history-1",""))
            action("bots-review")
            choose(0,"Pico")
            capture("02-review")
            assert "bots-copy-destination" in labels()
            action("bots-open")
            calls=home/"calls.jsonl"
            wait(calls.exists)
            expected=["bot","chats","open","chat-Pico","--bot","Pico","--focus","--environment","local","--json"]
            assert json.loads(calls.read_text())==expected
            print("Fake only, validated destination",expected,flush=True)
            (home/"deny").touch()
            action("bots-open")
            wait(lambda:len(calls.read_text().splitlines())==2)
            assert all(json.loads(line)==expected for line in calls.read_text().splitlines())
            (home/"deny").unlink()
            capture("02-open-failed")
            action("bots-close")
            action("bots-history-0")
            action("bots-platform-1")
            action("bots-card-1")
            if args.window=="compact":action("bots-lane-1")
            capture("02-no-running")
            action("bots-history-1")
            capture("02-history-review")
            if args.locale=="ko":
                wait(lambda:"내 확인" in labels().get("bots-row-0-0",""))
            action("bots-history-0")
            action("bots-card-0")
            capture("03-parallel")
            assert "bots-workers-1-0" in labels(),labels()
            action("bots-row-1-0")
            capture("04-detail")
            action("bots-close")
            action("bots-workers-1-0")
            capture("04-workers")
            action("bots-row-1-2")
            capture("04-worker")
            action("bots-technical")
            capture("04-technical")
            action("bots-close")
            action("bots-workers-1-0")
            delegation("atlas","보낸 위임")
            action("bots-card-2")
            delegation("orbit","받은 위임")
            action("bots-clear")
            action("bots-platform-0")
            delegation("all","위임")
            action("bots-platform-2")
            action("bots-history-1")
            capture("05-history")
            choose(2,"제품 지표 요약")
            capture("06-cron")
            action("bots-more")
            capture("06-expanded")
            for page in ["25-48","49-72","73-90"]:
                action("bots-more")
                capture("06-page-"+page)
            wait(lambda:"bots-more" not in labels())
            action("bots-earlier")
            capture("06-back-49-72")
            action("bots-close")
            action("bots-card-1")
            capture("06-studio")
            choose(2,"접근성 일일 점검")
            capture("06-mixed")
            action("bots-close")
            choose(2,"주간 백업")
            capture("06-ledger")
            action("bots-close")
            action("bots-history-0")
            action("bots-platform-0")
            action("bots-next")
            capture("07-many")
            if args.window=="compact" and args.reconnect:
                action("bots-next")
                action("bots-next")
            if args.reconnect:
                action("display")
                action("bots-history-1")
                choose(0,"Iris")
                wait(lambda:"bots-open" in labels())
                (home/"offline").touch()
                wait(lambda:"bots-open" not in labels() and "bots-copy-destination" in labels())
                capture("08-offline-detail")
                records=json.loads((home/"records.json").read_text())
                item=records["Iris"]["items"][0]
                item.update(status="done",version=8,closedAt=int(time.time()*1000))
                (home/"records.json").write_text(json.dumps(records))
                cache=next(data.glob("bots-v2-Orca*.json"))
                def refreshed():
                    snap=json.loads(cache.read_text())
                    return any(bot["id"]=="Iris" and any(task["id"]=="item/Iris-0" and
                        task["state"]=="Done" and len(task["changes"])==2 for task in bot["tasks"])
                        for bot in snap["bots"])
                assert not refreshed()
                (home/"offline").unlink()
                wait(refreshed)
                time.sleep(.8)
                wait(lambda:"bots-open" in labels())
                capture("09-reconnected")
                action("bots-close")
                capture("09-return")
            assert len(calls.read_text().splitlines())==3
            action("view-projects")
            capture("10-return")
        finally:
            for p in reversed(procs):
                if p.poll() is None:p.terminate()
                p.wait(timeout=8)
if __name__=="__main__":
    main()
