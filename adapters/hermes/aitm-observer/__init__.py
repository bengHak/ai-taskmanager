"""Fail-open Hermes observer. Only IDs, timestamps and enumerated states leave this process."""
import datetime as dt
import json
import logging
import os
import subprocess
import threading
import time
import uuid

log = logging.getLogger(__name__)


def register(ctx):
    epoch = time.time_ns() // 1_000_000
    instance = uuid.uuid4().hex
    lock = threading.Lock()
    turns = {}
    sequence = 0
    kinds = {
        "on_session_start": "observer.snapshot", "pre_llm_call": "request.submitted",
        "pre_api_request": "generation.started", "pre_tool_call": "tool.started",
        "post_tool_call": "run.active", "on_human_input_request": "input.required",
        "on_human_input_resolved": "run.active", "post_llm_call": "response.ready",
        "on_session_end": "run.ended", "on_session_finalize": "observer.lost",
    }

    def observe(hook, kwargs):
        nonlocal sequence
        session = kwargs.get("session_id")
        if not session:
            return
        with lock:
            if hook=="pre_llm_call" or session not in turns:
                turns[session] = str(kwargs.get("turn_id") or uuid.uuid4())
            turn = str(kwargs.get("turn_id") or turns[session])
            kind = kinds[hook]
            payload = None
            if kind == "response.ready":
                payload = {"result_id":turn, "historical":False}
            elif kind == "input.required":
                payload = {"reason":"user_input"}
            elif kind == "run.ended":
                if kwargs.get("interrupted"):
                    payload = {"outcome":"interrupted"}
                elif kwargs.get("completed"):
                    payload = {"outcome":"completed"}
                else:
                    kind = "run.inactive"
            sequence += 1
            event = dict(schema_version=1, event_id=uuid.uuid4().hex, source_id="Hermes",
                         session_id=str(session), observer_id=instance, epoch=epoch, seq=sequence,
                         observed_at=dt.datetime.now(dt.timezone.utc).isoformat(),
                         request_id=turn, run_id=turn, call_id=str(kwargs.get("tool_call_id") or kwargs.get("api_request_id") or ""),
                         evidence="Hermes observer", kind=kind)
            if payload is not None:
                event["payload"] = payload
            try:
                subprocess.run([os.getenv("AITM_BIN","aitm"),"replay"], input=json.dumps(event)+"\n",
                               text=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True, timeout=2)
            except (OSError, subprocess.SubprocessError):
                log.debug("AITM collector unavailable")
            if hook == "on_session_finalize":
                turns.pop(session,None)

    for hook in kinds:
        ctx.register_hook(hook, lambda _hook=hook, **kwargs: observe(_hook,kwargs))
