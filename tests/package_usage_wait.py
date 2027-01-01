"""Run dashboard and subscription refresh checks against the exact binaries in a release ZIP."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile

from subscription_freshness import exercise_subscription_freshness
from usage_dashboard import EXE, ROOT, THREAD, antigravity_db, logs, orca_session_root, put


def clear_fixture_history(cli, env):
    # These scenarios intentionally rewrite the same sessions into unrelated
    # timelines. Log replacement alone no longer discards previous observations.
    subprocess.run([cli, "usage", "dashboard", "--clear-history", "--yes"],
                   env=env, timeout=10, check=True)


def write_rollout(codex, thread, events):
    rows = [dict(type="session_meta", payload=dict(id=thread, model_provider="openai",
                                                   cwd="/private-workspace"))]
    for stamp, model, tokens in events:
        t = f"2026-12-{stamp}Z"
        rows.extend([
            dict(type="turn_context", timestamp=t, payload=dict(model=model)),
            dict(type="event_msg", timestamp=t, payload=dict(type="token_count", info=dict(
                last_token_usage=dict(input_tokens=tokens - 10, output_tokens=10)))),
        ])
    put(codex.with_name(codex.name.replace(THREAD, thread)), "".join(json.dumps(row) + "\n" for row in rows))


def exercise_model_changes(cli, env, codex):
    """Use the bundled collector and events helper. The top absolute model never changes."""
    query = {"period": {"Custom": ["2026-12-10", "2026-12-11"]}, "clients": ["codex"]}
    dashboard = [cli, "usage", "dashboard"]

    def read(*flags, **filters):
        args = [*dashboard, "--query", json.dumps(dict(query, **filters)), *flags]
        raw = subprocess.check_output(args, env=env, timeout=20).decode()
        assert all(secret not in raw for secret in [THREAD, "PRIVATE_SEARCH", "private-workspace"])
        return raw

    def compare(*flags, **filters):
        return json.loads(read("--compare-models", "--json", *flags, **filters))

    a, b = "gpt-5", "gpt-5-mini"
    for first, second, leader in [(3700, 800, a), (2800, 1700, b)]:
        write_rollout(codex, THREAD, [
            ("07T14:59:59", "outside", 9000),
            ("07T15:00:00", a, 3000),  # Dec 8 at midnight in Seoul
            ("09T14:59:59", b, 1000),
            ("09T15:00:00", a, first),
            ("11T14:59:59", b, second),
            ("11T15:00:00", "outside", 9000),
        ])
        doc = compare("--refresh", "--wait", "15")
        assert doc["status"] == "ready" and not doc["local_fallback"] and doc["collected_at_ms"], doc
        assert doc["timezone"] == "Asia/Seoul" and doc["filters"]["clients"] == ["codex"], doc
        assert doc["previous_dates"] == ["2026-12-08", "2026-12-09"], doc
        assert doc["current_dates"] == query["period"]["Custom"], doc
        report = doc["report"]
        assert report["total"] == dict(previous=4000, current=4500, delta=500), report
        expected = [dict(provider="openai", model=model, previous=old, current=new, delta=new-old)
                    for model, old, new in [(a, 3000, first), (b, 1000, second)]]
        assert report["rows"] == sorted(expected, key=lambda row: -row["delta"]), report
        assert report["rows"][0]["model"] == leader
        text = read("--compare-models")
        assert all(s in text for s in ["2026-12-08", "2026-12-11", "Asia/Seoul", "codex", "+500", "+700", "-200"])
        assert text.index(f'"{leader}"') < text.index(f'"{b if leader == a else a}"'), text
        default = json.loads(read(group="Model"))
        assert set(default) == {"version", "timezone", "status", "local_fallback", "collected_at_ms", "report"}
        assert [r["tokens"] for r in default["report"]["rows"]] == [first, second], default
        assert default["collected_at_ms"] == doc["collected_at_ms"]
        print(f"Model changes: {a} {first-3000:+}, {b} {second-1000:+}, total +500, leader {leader}.", flush=True)

    filtered = compare(search="MINI", scope=[{"Agent": "codex"}], providers=["openai"])
    assert filtered["report"]["total"] == dict(previous=1000, current=1700, delta=700), filtered
    assert filtered["filters"]["search_applied"] and filtered["filters"]["scope"] == ["Agent"]
    empty = compare(search="PRIVATE_SEARCH", scope=[{"Session": ["codex", THREAD]}])
    assert empty["report"] == dict(rows=[], total=dict(previous=None, current=None, delta=None)), empty
    read("--compare-models", search="PRIVATE_SEARCH", scope=[{"Session": ["codex", THREAD]}])
    # One-day windows isolate a newly observed and a disappeared model.
    one = compare(period={"Custom": ["2026-12-10", "2026-12-10"]})["report"]
    assert [(r["previous"], r["current"], r["delta"]) for r in one["rows"]] == [
        (None, 2800, 2800), (1000, None, -1000)], one
    for args in [["--all"], ["--query", '{"period":"All"}'],
                 ["--query", '{"scope":[{"Day":"2026-12-10"}]}']]:
        result = subprocess.run([*dashboard, "--compare-models", *args], env=env, capture_output=True, timeout=10)
        assert result.returncode and not result.stdout, result
    print("Packaged model comparison passed local date boundaries, filters, missing counts and privacy.")


def exercise_model_cache(cli, env, codex):
    """Keep input and pooled shares constant while swapping the affected model."""
    command = [cli, "usage", "dashboard"]
    flag = "--compare-model-cache"
    query = dict(period={"Custom": ["2026-12-10", "2026-12-11"]})
    a, b = "gpt-5", "gpt-5-mini"

    def read(*args, **filters):
        raw = subprocess.check_output([*command, flag, "--query", json.dumps(dict(query, **filters)), *args],
                                      env=env, timeout=20).decode()
        assert all(s not in raw for s in [THREAD, "PRIVATE_TEST_PROMPT", "private-workspace", "PRIVATE_SEARCH"])
        return raw

    def usage(cached, total=1000):
        counts = dict(input_tokens=total, output_tokens=10)
        if cached is not None:
            counts["cached_input_tokens"] = cached
        return counts

    for first, second, leader in [(200, 800, a), (800, 200, b)]:
        clear_fixture_history(cli, env)
        seed_usage(codex, THREAD, [
            ("07T14:59:59", a, usage(1)), ("07T15:00:00", a, usage(800)),
            ("09T14:59:59", b, usage(800)), ("09T15:00:00", a, usage(first)),
            ("11T14:59:59", b, usage(second)), ("11T15:00:00", b, usage(1)),
        ])
        doc = json.loads(read("--refresh", "--wait", "15", "--json"))
        assert doc["comparison"] == "model_cache" and doc["filters"]["clients"] == ["codex"], doc
        assert doc["status"] == "ready" and not doc["local_fallback"] and doc["timezone"] == "Asia/Seoul"
        assert doc["previous_dates"] == ["2026-12-08", "2026-12-09"] and doc["current_dates"] == query["period"]["Custom"]
        rows = doc["report"]["rows"]
        assert [r["model"] for r in rows] == [leader, b if leader == a else a], doc
        assert [r["delta_percentage_points"] for r in rows] == [-60, 0] and not doc["report"]["unavailable"]
        assert all(r["provider"] == "openai" and r["previous"]["cache_read_percent"] == 80 for r in rows)
        assert all(r[side]["eligible_input_tokens"] == 1000 for r in rows for side in ("previous", "current"))
        assert [r["current"]["cache_read"] for r in rows] == [200, 800]
        text = read()
        assert text.index(f'"{leader}"') < text.index(f'"{rows[1]["model"]}"'), text
        assert all(s in text for s in ["80.00%", "20.00%", "-60.00 pp", "+0.00 pp", "Model / provider"])
        baseline = json.loads(subprocess.check_output([*command, "--compare-models", "--json", "--query",
                                                       json.dumps(dict(query, clients=["codex"]))], env=env, timeout=10))
        assert "comparison" not in baseline and [r["delta"] for r in baseline["report"]["rows"]] == [0, 0]
        print(f"Model cache: {leader} first in text and JSON, 80% to 20% (-60 pp), other unchanged, "
              "1000 input each, pooled 50%, token changes 0.", flush=True)

    filtered = json.loads(read("--json", scope=[{"Session": ["codex", THREAD]}], search="MINI",
                               providers=["openai"], models=[["openai", a], ["openai", b]]))
    assert filtered["report"]["rows"] == rows[:1], filtered
    assert not json.loads(read("--json", search="PRIVATE_SEARCH"))["report"]["rows"]
    for filters in [dict(period="All"), dict(scope=[{"Day": "2026-12-10"}]), dict(clients=["claude"])]:
        result = subprocess.run([*command, flag, "--query", json.dumps(filters)], env=env, capture_output=True, timeout=10)
        assert result.returncode and not result.stdout

    clear_fixture_history(cli, env)
    seed_usage(codex, THREAD, [
        ("08T01:00:00", a, usage(50, 50)), ("08T02:00:00", a, usage(750, 950)),
        ("08T03:00:00", b, usage(800)), ("10T01:00:00", a, usage(0)),
        ("10T02:00:00", b, usage(200)), ("10T03:00:00", b, usage(None)),
    ])
    report = json.loads(read("--refresh", "--wait", "15", "--json"))["report"]
    ranked, = report["rows"]
    partial, = report["unavailable"]
    assert ranked["model"] == a and ranked["current"]["cache_read"] == 0 and ranked["delta_percentage_points"] == -80
    assert partial["model"] == b and partial["current"]["records"] == 2
    assert partial["current"]["cache_read_percent"] is partial["delta_percentage_points"] is None
    print("Model cache passed weighted sums, measured zero, partial coverage, scope and privacy.", flush=True)


def reference(thread):
    pair = json.dumps(["codex", thread], separators=(",", ":")).encode()
    return hashlib.sha256(pair).hexdigest()[:24]


def exercise_session_changes(cli, env, codex):
    """Keep model totals and the largest session fixed while changing the fastest grower."""
    model = "gpt-5"
    query = dict(period={"Custom": ["2026-12-10", "2026-12-11"]}, clients=["codex"],
                 models=[["openai", model]])
    command = [cli, "usage", "dashboard", "--compare-sessions"]
    other = THREAD[:-1] + "2"

    def read(*flags, **filters):
        args = [*command, "--query", json.dumps(dict(query, **filters)), *flags]
        raw = subprocess.check_output(args, env=env, timeout=20).decode()
        assert all(s not in raw for s in [THREAD, other, "private-workspace", "PRIVATE_SEARCH"])
        return raw

    def compare(*flags, **filters):
        return json.loads(read("--json", *flags, **filters))

    for first, second, leader in [(2000, 500, THREAD), (1300, 1200, other)]:
        write_rollout(codex, THREAD, [
            ("07T14:59:59", model, 9000),  # Outside on either side in Seoul.
            ("07T15:00:00", model, 1400),
            ("09T15:00:00", model, first),
            ("10T12:00:00", "gpt-5-mini", 9500),
            ("11T15:00:00", model, 9000),
        ])
        write_rollout(codex, other, [("09T14:59:59", model, 600), ("11T14:59:59", model, second)])
        doc = compare("--refresh", "--wait", "15")
        assert doc["comparison"] == "sessions" and doc["status"] == "ready" and not doc["local_fallback"]
        assert doc["timezone"] == "Asia/Seoul" and doc["previous_dates"] == ["2026-12-08", "2026-12-09"]
        assert doc["current_dates"] == query["period"]["Custom"] and doc["filters"]["models"] == query["models"]
        expected = [dict(client="codex", session_ref=reference(thread), previous=old, current=new, delta=new-old)
                    for thread, old, new in [(THREAD, 1400, first), (other, 600, second)]]
        rows = sorted(expected, key=lambda row: -row["delta"])
        assert doc["report"] == dict(total=dict(previous=2000, current=2500, delta=500), rows=rows), doc
        assert rows[0]["session_ref"] == reference(leader)
        text = read()
        assert all(s in text for s in ["2026-12-08", "2026-12-11", "Asia/Seoul", "codex", "openai",
                                       model, "+500", "+600", "-100"]), text
        assert text.index(rows[0]["session_ref"]) < text.index(rows[1]["session_ref"]), text
        print(f"Session changes: openai/{model} 2000 -> 2500, A {first-1400:+}, B {second-600:+}, "
              f"leader {reference(leader)}.", flush=True)

    filtered = compare(search=other, providers=["openai"], scope=[{"Agent": "codex"}])
    assert filtered["filters"]["search_applied"] and filtered["filters"]["scope"] == ["Agent"]
    assert filtered["report"]["total"] == dict(previous=600, current=1200, delta=600), filtered
    assert compare(scope=[{"Session": ["codex", THREAD]}])["report"]["rows"] == [rows[1]]
    for filters in [dict(providers=["google"]), dict(clients=["claude"]), dict(search="PRIVATE_SEARCH")]:
        assert compare(**filters)["report"] == dict(rows=[], total=dict(previous=None, current=None, delta=None))
    one = compare(period={"Custom": ["2026-12-10", "2026-12-10"]})["report"]
    assert [(r["previous"], r["current"], r["delta"]) for r in one["rows"]] == [
        (None, 1300, 1300), (600, None, -600)], one
    for filters, flags in [({}, []), (dict(query, models=[["openai", model], ["other", model]]), []),
                           (dict(query, models=[["unknown", model]]), []), (query, ["--compare-models"]),
                           (query, ["--all"]), (dict(query, period="All"), []),
                           (dict(query, scope=[{"Day": "2026-12-10"}]), []),
                           (dict(query, clients=["/private-workspace"]), []),
                           (dict(query, models=[["openai", "C:/private-workspace/model"]]), []),
                           (dict(query, models=[["openai", "ns/sk-PRIVATE_SEARCH"]]), [])]:
        result = subprocess.run([*command, "--query", json.dumps(filters), *flags],
                                env=env, capture_output=True, timeout=10)
        assert result.returncode and not result.stdout, result
        assert b"private-workspace" not in result.stderr and b"PRIVATE_SEARCH" not in result.stderr
    print("Packaged session comparison passed date boundaries, filters, new and missing sessions, and privacy.")


def seed_usage(codex, thread, events):
    rows = [dict(type="session_meta", payload=dict(id=thread, model_provider="openai",
                                                   cwd="/private-workspace"))]
    rows.append(dict(type="event_msg", payload=dict(type="user_message", message="PRIVATE_TEST_PROMPT")))
    for stamp, name, usage in events:
        t = f"2026-12-{stamp}Z"
        rows.extend([
            dict(type="turn_context", timestamp=t, payload=dict(model=name)),
            dict(type="event_msg", timestamp=t, payload=dict(type="token_count", info=dict(
                last_token_usage=usage))),
        ])
    put(codex.with_name(codex.name.replace(THREAD, thread)), "".join(json.dumps(r) + "\n" for r in rows))


def exercise_component_changes(cli, env, codex):
    """Use real Codex nested counters, including both edges of each Seoul period."""
    model = "gpt-5.1"
    query = dict(period={"Custom": ["2026-12-10", "2026-12-11"]}, clients=["codex"],
                 models=[["openai", model]])
    command = [cli, "usage", "dashboard", "--compare-components"]
    other = THREAD[:-1] + "2"

    def read(*flags, **filters):
        args = [*command, "--query", json.dumps(dict(query, **filters)), *flags]
        raw = subprocess.check_output(args, env=env, timeout=20).decode()
        assert all(s not in raw for s in [THREAD, other, "private-workspace", "PRIVATE_SEARCH"])
        return raw

    def compare(*flags, **filters):
        return json.loads(read("--json", *flags, **filters))

    def usage(fresh, output, cached=250, reasoning=80):
        return dict(input_tokens=fresh+cached, cached_input_tokens=cached,
                    output_tokens=output+reasoning, reasoning_output_tokens=reasoning,
                    total_tokens=fresh+cached+output+reasoning)

    def counts(report):
        return {r["component"]: (r["previous"], r["current"], r["delta"]) for r in report["rows"]}

    zero = usage(0, 0, 50, 20)
    seed_usage(codex, other, [("09T14:59:59", model, zero), ("11T14:59:59", model, zero)])
    for fresh, output, leader in [(1400, 700, "fresh_input"), (1100, 1000, "output")]:
        seed_usage(codex, THREAD, [
            ("07T14:59:59", model, usage(9000, 1)),
            ("07T15:00:00", model, usage(1000, 600)),
            ("09T15:00:00", model, usage(fresh, output)),
            ("10T12:00:00", "gpt-5-mini", usage(9500, 1)),
            ("11T15:00:00", model, usage(9000, 1)),
        ])
        doc = compare("--refresh", "--wait", "15")
        assert doc["comparison"] == "components" and doc["status"] == "ready" and not doc["local_fallback"]
        assert doc["timezone"] == "Asia/Seoul" and doc["previous_dates"] == ["2026-12-08", "2026-12-09"]
        assert doc["current_dates"] == query["period"]["Custom"] and doc["filters"]["models"] == query["models"]
        report = doc["report"]
        assert report["total"] == dict(previous=2000, current=2500, delta=500), report
        assert report["previous_records"] == report["current_records"] == 2
        assert counts(report) == dict(fresh_input=(1000, fresh, fresh-1000), output=(600, output, output-600),
                                      cache_read=(300, 300, 0), reasoning=(100, 100, 0),
                                      cache_write=(None, None, None)), report
        assert report["rows"][0]["component"] == leader
        assert all(r["previous_coverage"] == r["current_coverage"] ==
                   ("missing" if r["component"] == "cache_write" else "complete") for r in report["rows"])
        text = " ".join(read().split())
        for line in ["2000 2500 +500 Total", f"1000 {fresh} {fresh-1000:+} Fresh input",
                     f"600 {output} {output-600:+} Output", "300 300 +0 Cache reads",
                     "100 100 +0 Reasoning", "complete / complete", "missing / missing"]:
            assert line in text, text
        assert (text.index("Fresh input") < text.index("Output")) == (leader == "fresh_input"), text
        print(f"Component changes: openai/{model} 2000 -> 2500, fresh input {fresh-1000:+}, "
              f"output {output-600:+}, cache reads 300 -> 300, reasoning 100 -> 100, leader {leader}.", flush=True)

    filtered = compare(scope=[{"Session": ["codex", other]}], search="GPT-5.1", providers=["openai"])
    assert filtered["filters"]["scope"] == ["Session"] and filtered["filters"]["search_applied"]
    for key in ["fresh_input", "output"]:
        assert counts(filtered["report"])[key] == (0, 0, 0), filtered
    assert filtered["report"]["cache_read_share"] == dict(previous_percent=100, current_percent=100,
                                                          delta_percentage_points=0)
    for filters in [dict(providers=["google"]), dict(clients=["claude"]), dict(search="PRIVATE_SEARCH"),
                    dict(scope=[{"Agent": "claude"}]), dict(models=[["other", model]])]:
        empty = compare(**filters)["report"]
        assert empty["total"] == dict(previous=None, current=None, delta=None), empty
        assert all(n == (None, None, None) for n in counts(empty).values())
        assert all(n is None for n in empty["cache_read_share"].values())
    seed_usage(codex, other, [("09T14:59:59", model, zero), ("11T14:59:59", model, dict(output_tokens=20))])
    partial = compare("--refresh", "--wait", "15")["report"]
    assert counts(partial)["fresh_input"] == (1000, 1100, None), partial
    assert partial["eligible_input_tokens"] == dict(previous=1300, current=None, delta=None), partial
    assert partial["cache_read_share"] == dict(previous_percent=30000/1300, current_percent=None,
                                               delta_percentage_points=None), partial
    assert "23.08% — — Cache reads as a share" in " ".join(read().split())
    assert "complete / partial" in read()
    missing = compare(scope=[{"Session": ["codex", other]}])["report"]
    assert counts(missing)["fresh_input"] == (0, None, None), missing
    assert counts(missing)["output"] == (0, 20, 20), missing
    for filters, flags in [({}, []), (dict(query, models=[["openai", model], ["other", model]]), []),
                           (dict(query, models=[["unknown", model]]), []), (query, ["--compare-sessions"]),
                           (query, ["--all"]), (dict(query, scope=[{"Day": "2026-12-10"}]), []),
                           (dict(query, models=[["openai", "ns/sk-PRIVATE_SEARCH"]]), [])]:
        result = subprocess.run([*command, "--query", json.dumps(filters), *flags],
                                env=env, capture_output=True, timeout=10)
        assert result.returncode and not result.stdout and b"PRIVATE_SEARCH" not in result.stderr, result
    print("Packaged component comparison passed boundaries, filters, zero, missing, partial, overlap and privacy.")

    # Codex includes the reads in raw input. Give the records different weights
    # so averaging per-record percentages cannot pass this check.
    seed_usage(codex, other, [("09T14:59:59", model, usage(0, 10, 100, 2)),
                              ("11T14:59:59", model, usage(0, 10, 100, 2))])
    seed_usage(codex, THREAD, [("07T15:00:00", model, usage(200, 10, 700, 2)),
                               ("09T15:00:00", model, usage(600, 10, 300, 2)),
                               ("10T12:00:00", "gpt-5-mini", usage(9000, 1))])
    doc = compare("--refresh", "--wait", "15")
    assert doc["status"] == "ready" and not doc["local_fallback"]
    assert doc["timezone"] == "Asia/Seoul" and doc["previous_dates"] == ["2026-12-08", "2026-12-09"]
    assert doc["current_dates"] == query["period"]["Custom"] and doc["filters"]["models"] == query["models"]
    report = doc["report"]
    assert report["total"] == dict(previous=1024, current=1024, delta=0), report
    assert counts(report)["fresh_input"] == (200, 600, 400) and counts(report)["cache_read"] == (800, 400, -400)
    assert report["eligible_input_tokens"] == dict(previous=1000, current=1000, delta=0), report
    assert report["cache_read_share"] == dict(previous_percent=80, current_percent=40,
                                               delta_percentage_points=-40), report
    text = " ".join(read().split())
    for value in ["Asia/Seoul", "2026-12-08 to 2026-12-09", "2026-12-10 to 2026-12-11", "openai", model,
                  "1000 1000 +0 Eligible input tokens (fresh input + cache reads)",
                  "80.00% 40.00% -40.00 pp Cache reads as a share of eligible input", "pp = percentage points"]:
        assert value in text, text
    print(f"Cache read share: openai/{model}, Asia/Seoul Dec 8-9 -> 10-11, 1000 eligible input tokens each, "
          "fresh 200 -> 600, reads 800 -> 400, 80% -> 40% (-40 pp).", flush=True)


def exercise_model_components(cli, env, codex):
    """Check two independent rankings against the packaged collector and events helper."""
    command = [cli, "usage", "dashboard"]
    flag = "--compare-model-components"
    query = dict(period={"Custom": ["2026-12-10", "2026-12-11"]}, clients=["codex"])
    a, b = "gpt-5", "gpt-5-mini"
    refresh = ["--refresh", "--wait", "15"]

    def read(*args, mode=flag, **filters):
        raw = subprocess.check_output([*command, mode, "--query", json.dumps(dict(query, **filters)), *args],
                                      env=env, timeout=20).decode()
        assert all(s not in raw for s in [THREAD, "private-workspace", "PRIVATE_SEARCH", "PRIVATE_TEST_PROMPT"])
        return raw

    def report(*args, **filters):
        return json.loads(read("--json", *args, **filters))["report"]

    def usage(fresh, output, cached=250, reasoning=80):
        return dict(input_tokens=fresh+cached, cached_input_tokens=cached, output_tokens=output+reasoning,
                    reasoning_output_tokens=reasoning, total_tokens=fresh+cached+output+reasoning)

    def row(model, previous, current, largest=False):
        return dict(provider="openai", model=model, previous=previous, current=current,
                    delta=None if None in (previous, current) else current-previous, largest_increase=largest)

    for first, second, fresh, output in [(900, 100, a, b), (100, 900, b, a)]:
        clear_fixture_history(cli, env)
        seed_usage(codex, THREAD, [
            ("07T14:59:59", a, usage(9000, 1)), ("07T15:00:00", a, usage(1000, 600)),
            ("09T14:59:59", b, usage(1000, 600)), ("09T15:00:00", a, usage(1000+first, 600+second)),
            ("11T14:59:59", b, usage(1000+second, 600+first)), ("11T15:00:00", b, usage(1, 9000)),
        ])
        doc = json.loads(read("--json", *refresh, ascending=True, sort="Name"))
        assert doc["version"] == 1 and doc["comparison"] == "model_components"
        assert doc["status"] == "ready" and not doc["local_fallback"] and doc["collected_at_ms"]
        assert doc["timezone"] == "Asia/Seoul" and doc["previous_dates"] == ["2026-12-08", "2026-12-09"]
        assert doc["current_dates"] == query["period"]["Custom"] and doc["filters"]["clients"] == ["codex"]
        assert doc["report"]["unit"] == "tokens"
        totals = report(mode="--compare-models")["rows"]
        assert {r["model"]: (r["previous"], r["current"], r["delta"]) for r in totals} == {
            a: (1930, 2930, 1000), b: (1930, 2930, 1000)}, totals
        text = " ".join(read().split())
        for value in ["Asia/Seoul", "2026-12-08 to 2026-12-09", "2026-12-10 to 2026-12-11", "codex"]:
            assert value in text, text
        for key, label, prior, leader, other in [("fresh_input", "Fresh input", 1000, fresh, output),
                                                 ("output", "Output", 600, output, fresh)]:
            assert doc["report"][key] == dict(rows=[row(leader, prior, prior+900, True),
                                                     row(other, prior, prior+100)], unavailable=[]), doc
            line = f"{label} tokens Previous Current Change Model / provider "
            line += f'{prior} {prior+900} +900 "{leader}" / "openai" Largest increase '
            line += f'{prior} {prior+100} +100 "{other}" / "openai"'
            assert line in text, text
        assert text.count("Largest increase") == 2
        print(f"Model components Seoul Dec 8-9 to 10-11: both 1930 to 2930 (+1000). Fresh input {fresh} "
              f"1000 to 1900 (+900), output {output} 600 to 1500 (+900), other +100 each in text and JSON.", flush=True)

    for filters in [dict(search="MINI"), dict(models=[["openai", b]]), dict(scope=[{"Model": ["openai", b]}])]:
        assert report(**filters)["output"]["rows"] == [row(b, 600, 700, True)]
    # The session distribution fixture also left a current-only Claude record.
    claude = report(clients=["claude"])
    for component in ("fresh_input", "output"):
        assert not claude[component]["rows"], claude
        missing, = claude[component]["unavailable"]
        assert (missing["provider"], missing["model"], missing["delta"]) == ("anthropic", "claude-sonnet-4-6", None)
    for filters in [dict(search="PRIVATE_SEARCH"), dict(providers=["other"]), dict(clients=["other"]),
                    dict(scope=[{"Agent": "other"}]), dict(models=[["other", a]])]:
        empty = report(**filters)
        assert empty["fresh_input"] == empty["output"] == dict(rows=[], unavailable=[]), (filters, empty)
    for filters, flags in [(query, ["--compare-model-cache"]), (query, ["--all"]),
                           (dict(scope=[{"Day": "2026-12-10"}]), []), (dict(clients=["sk-PRIVATE_SEARCH"]), [])]:
        result = subprocess.run([*command, flag, "--query", json.dumps(filters), *flags],
                                env=env, capture_output=True, timeout=10)
        assert result.returncode and not result.stdout and b"PRIVATE_SEARCH" not in result.stderr

    clear_fixture_history(cli, env)
    c, d = "gpt-5.1", "gpt-5.2"
    seed_usage(codex, THREAD, [
        ("08T01:00:00", a, usage(0, 0)), ("08T02:00:00", b, usage(10, 10)),
        ("08T03:00:00", c, usage(10, 9000)), ("10T01:00:00", a, usage(50, 0, 0)),
        ("10T02:00:00", b, usage(9000, 1)), ("10T02:00:01", b, dict(input_tokens=5000, output_tokens=1)),
        ("10T03:00:00", c, dict(input_tokens=61, cached_input_tokens=1)),
        ("10T04:00:00", d, usage(9000, 9000)),
    ])
    result = report(*refresh)
    assert result["fresh_input"] == dict(rows=[row(a, 0, 50, True), row(c, 10, 60, True)],
                                        unavailable=[row(b, 10, None), row(d, None, 9000)]), result
    assert result["output"] == dict(rows=[row(a, 0, 0), row(b, 10, 2)],
                                   unavailable=[row(c, 9000, None), row(d, None, 9000)]), result
    text = " ".join(read().split())
    assert text.count("Largest increase") == 2 and text.count("No increase among comparable models.") == 1
    assert f'10 — — "{b}"' in text and f'9000 — — "{c}"' in text and f'0 0 +0 "{a}"' in text
    print("Model components passed ties, zeros, incomplete coverage, missing periods, filters and privacy.", flush=True)


def exercise_session_components(cli, env, codex):
    """Swap the two component leaders without changing session or model totals."""
    model = "gpt-5.1"
    query = dict(period={"Custom": ["2026-12-10", "2026-12-11"]}, clients=["codex"],
                 models=[["openai", model]])
    flag = "--compare-session-components"
    command = [cli, "usage", "dashboard"]
    a, b, c, d, e, f = threads = [THREAD[:-1] + str(i) for i in range(1, 7)]

    def read(*args, mode=flag, **filters):
        raw = subprocess.check_output([*command, mode, "--query", json.dumps(dict(query, **filters)), *args],
                                      env=env, timeout=20).decode()
        for secret in [*threads, "PRIVATE SESSION", "private-workspace", "PRIVATE_SEARCH", "PRIVATE_TEST_PROMPT"]:
            assert secret not in raw
        return raw

    def compare(*args, **filters):
        return json.loads(read("--json", *args, **filters))

    def usage(fresh, output, cached=250, reasoning=80):
        return dict(input_tokens=fresh+cached, cached_input_tokens=cached,
                    output_tokens=output+reasoning, reasoning_output_tokens=reasoning,
                    total_tokens=fresh+cached+output+reasoning)

    def row(thread, previous, current, largest=False):
        delta = current-previous if None not in (previous, current) else None
        return dict(client="codex", session_ref=reference(thread), previous=previous, current=current,
                    delta=delta, largest_increase=largest)

    refresh = ["--refresh", "--wait", "15"]
    for first, second in [(400, 100), (100, 400)]:
        clear_fixture_history(cli, env)
        base = usage(1000, 600)
        seed_usage(codex, a, [("07T14:59:59", model, usage(9000, 1)), ("07T15:00:00", model, base),
                              ("09T15:00:00", model, usage(1000+first, 600+second)),
                              ("10T02:00:00", "gpt-5-mini", usage(9000, 1)),
                              ("11T15:00:00", model, usage(1, 9000))])
        seed_usage(codex, b, [("09T14:59:59", model, base), ("11T14:59:59", model, usage(1000+second, 600+first))])
        doc = compare(*refresh, sort="Name", ascending=True)
        assert doc["version"] == 1 and doc["comparison"] == "session_components"
        assert doc["status"] == "ready" and not doc["local_fallback"] and doc["collected_at_ms"]
        assert doc["timezone"] == "Asia/Seoul" and doc["previous_dates"] == ["2026-12-08", "2026-12-09"]
        assert doc["current_dates"] == query["period"]["Custom"] and doc["filters"]["models"] == query["models"]
        report = doc["report"]
        assert report["unit"] == "tokens" and report["previous_unattributed_records"] == report["current_unattributed_records"] == 0
        fresh, output = (a, b) if first == 400 else (b, a)
        text = " ".join(read().split())
        for value in ["Asia/Seoul", "2026-12-08 to 2026-12-09", "2026-12-10 to 2026-12-11", "codex", "openai", model]:
            assert value in text, text
        for name, label, prior, leader, other in [("fresh_input", "Fresh input", 1000, fresh, output),
                                                  ("output", "Output", 600, output, fresh)]:
            assert report[name] == dict(rows=[row(leader, prior, prior+400, True), row(other, prior, prior+100)],
                                        unavailable=[]), report
            line = f"{label} tokens Previous Current Change Session / client "
            line += f"{prior} {prior+400} +400 ref={reference(leader)} / codex Largest increase "
            line += f"{prior} {prior+100} +100 ref={reference(other)} / codex"
            assert line in text, text
        assert text.count("Largest increase") == 2
        totals = compare(mode="--compare-sessions")["report"]["rows"]
        assert {r["session_ref"]: r["delta"] for r in totals} == {reference(a): 500, reference(b): 500}
        pooled = compare(mode="--compare-components")["report"]
        assert pooled["total"] == dict(previous=3860, current=4860, delta=1000)
        assert {r["component"]: r["delta"] for r in pooled["rows"]} == dict(
            fresh_input=500, output=500, cache_read=0, reasoning=0, cache_write=None)
        print(f"Session components: openai/{model}, Seoul Dec 8-9 to 10-11, A and B each +500, model 3860 to 4860. "
              f"Fresh input {'A' if fresh == a else 'B'} 1000 to 1400 (+400), "
              f"output {'A' if output == a else 'B'} 600 to 1000 (+400), other +100 each in text and JSON.", flush=True)

    scoped = compare(search=a, providers=["openai"], scope=[{"Session": ["codex", a]}])
    assert scoped["filters"]["search_applied"] and scoped["filters"]["scope"] == ["Session"]
    assert scoped["report"]["fresh_input"]["rows"] == [row(a, 1000, 1100, True)]
    for filters in [dict(search="PRIVATE_SEARCH"), dict(providers=["other"]), dict(clients=["claude"]),
                    dict(scope=[{"Agent": "other"}]), dict(models=[["other", model]])]:
        empty = compare(**filters)["report"]
        assert empty["fresh_input"] == empty["output"] == dict(rows=[], unavailable=[])
    assert read(search="PRIVATE_SEARCH").count("No comparable sessions.") == 2
    for filters, flags in [({}, []), (dict(query, models=[["openai", model], ["other", model]]), []),
                           (dict(query, models=[["unknown", model]]), []), (query, ["--compare-session-cache"]),
                           (query, ["--all"]), (dict(query, scope=[{"Day": "2026-12-10"}]), []),
                           (dict(query, models=[["openai", "ns/sk-PRIVATE_SEARCH"]]), [])]:
        result = subprocess.run([*command, flag, "--query", json.dumps(filters), *flags],
                                env=env, capture_output=True, timeout=10)
        assert result.returncode and not result.stdout and b"PRIVATE_SEARCH" not in result.stderr

    clear_fixture_history(cli, env)
    for i, thread in enumerate([a, b]):
        seed_usage(codex, thread, [(f"08T03:0{i}:00", model, usage(0, i)), (f"10T03:0{i}:00", model, usage(50, 0, 0))])
    seed_usage(codex, c, [("08T03:02:00", model, usage(10, 10)), ("10T03:02:00", model, usage(9000, 1)),
                          ("10T03:02:01", model, dict(input_tokens=5000, output_tokens=1))])
    seed_usage(codex, d, [("08T03:03:00", model, usage(10, 9000)), ("10T03:03:00", model, usage(5, 9000)),
                          ("10T03:03:01", model, dict(input_tokens=6, cached_input_tokens=1))])
    seed_usage(codex, e, [("10T03:04:00", model, usage(9000, 9000))])
    seed_usage(codex, f, [("08T03:05:00", model, usage(9000, 9000))])
    seed_usage(codex, "PRIVATE SESSION", [("10T03:06:00", model, usage(9000, 9000))])
    report = compare(*refresh)["report"]
    assert report["previous_unattributed_records"] == 0 and report["current_unattributed_records"] == 1, report

    def ordered(rows):
        return sorted(rows, key=lambda r: r["session_ref"])

    assert report["fresh_input"]["rows"] == ordered([row(a, 0, 50, True), row(b, 0, 50, True)]) + [row(d, 10, 10)], report
    assert report["output"]["rows"] == [row(a, 0, 0), row(b, 1, 0), row(c, 10, 2)], report
    unmatched = [row(e, None, 9000), row(f, 9000, None)]
    assert report["fresh_input"]["unavailable"] == ordered([row(c, 10, None), *unmatched]), report
    assert report["output"]["unavailable"] == ordered([row(d, 9000, None), *unmatched]), report
    text = " ".join(read().split())
    assert text.count("Largest increase") == 2 and text.count("No increase among comparable sessions.") == 1
    assert f"10 — — ref={reference(c)}" in text and f"9000 — — ref={reference(d)}" in text
    assert f"0 0 +0 ref={reference(a)}" in text and f"1 0 -1 ref={reference(b)}" in text
    print("Session components passed ties, no increase, measured zeros, ambiguous cache, partial output, "
          "one-sided and unattributed records, local boundaries, filters and privacy.", flush=True)


def exercise_session_cache(cli, env, codex):
    """Keep pooled shares and session totals fixed while moving the decline."""
    model = "gpt-5.1"
    query = dict(period={"Custom": ["2026-12-10", "2026-12-11"]}, clients=["codex"],
                 models=[["openai", model]])
    command = [cli, "usage", "dashboard"]
    flag = "--compare-session-cache"
    a, b, c, d, e, f, g = threads = [THREAD[:-1] + str(i) for i in range(1, 8)]

    def read(*args, mode=flag, **filters):
        raw = subprocess.check_output([*command, mode, "--query", json.dumps(dict(query, **filters)), *args],
                                      env=env, timeout=20).decode()
        assert all(s not in raw for s in [*threads, "PRIVATE SESSION", "private-workspace", "PRIVATE_SEARCH", "PRIVATE_TEST_PROMPT"])
        return raw

    def compare(*args, **filters):
        return json.loads(read("--json", *args, **filters))

    def usage(cached, total=1000):
        counts = dict(input_tokens=total, output_tokens=10)
        if cached is not None:
            counts["cached_input_tokens"] = cached
        return counts

    def expected(cached):
        return dict(records=1, fresh_input=1000-cached, cache_read=cached,
                    eligible_input_tokens=1000, cache_read_percent=cached/10)

    for first, second, leader in [(200, 800, a), (800, 200, b)]:
        clear_fixture_history(cli, env)
        seed_usage(codex, a, [("07T14:59:59", model, usage(1)), ("07T15:00:00", model, usage(800)),
                              ("09T15:00:00", model, usage(first)), ("10T02:00:00", "gpt-5-mini", usage(1)),
                              ("11T15:00:00", model, usage(1))])
        seed_usage(codex, b, [("09T14:59:59", model, usage(800)), ("11T14:59:59", model, usage(second))])
        doc = compare("--refresh", "--wait", "15", sort="Name", ascending=False)
        assert doc["comparison"] == "session_cache" and doc["version"] == 1
        assert doc["status"] == "ready" and not doc["local_fallback"] and doc["collected_at_ms"]
        assert doc["timezone"] == "Asia/Seoul" and doc["previous_dates"] == ["2026-12-08", "2026-12-09"]
        assert doc["current_dates"] == query["period"]["Custom"] and doc["filters"]["models"] == query["models"]
        rows = [dict(client="codex", session_ref=reference(thread), previous=expected(800),
                     current=expected(n), delta_percentage_points=n/10-80) for thread, n in [(a, first), (b, second)]]
        rows.sort(key=lambda r: r["delta_percentage_points"])
        assert doc["report"] == dict(rows=rows, unavailable=[], previous_unattributed_records=0,
                                     current_unattributed_records=0), doc
        assert rows[0]["session_ref"] == reference(leader)
        text = " ".join(read().split())
        for part in ["Asia/Seoul", "2026-12-08 to 2026-12-09", "2026-12-10 to 2026-12-11",
                     "cache reads / eligible input (fresh input + cache reads)", "percentage points (pp)",
                     f"80.00% 20.00% -60.00 pp 200 → 800 800 → 200 1000 → 1000 ref={reference(leader)}",
                     "80.00% 80.00% +0.00 pp 200 → 200 800 → 800 1000 → 1000"]:
            assert part in text, text
        assert text.index(rows[0]["session_ref"]) < text.index(rows[1]["session_ref"])
        pooled = compare(mode="--compare-components")["report"]
        assert pooled["eligible_input_tokens"] == dict(previous=2000, current=2000, delta=0)
        assert pooled["cache_read_share"] == dict(previous_percent=80, current_percent=50, delta_percentage_points=-30)
        totals = compare(mode="--compare-sessions")["report"]["rows"]
        assert {r["session_ref"]: r["delta"] for r in totals} == {reference(a): 0, reference(b): 0}
        print(f"Session cache: openai/{model}, Seoul Dec 8-9 to 10-11, 1000 input each, both token deltas 0, "
              f"pooled 80% to 50%, largest drop {'A' if leader == a else 'B'} 80% to 20% (-60 pp), "
              "other 0 pp in text and JSON.", flush=True)

    scoped = compare(search=b, providers=["openai"], scope=[{"Session": ["codex", b]}])
    assert scoped["report"]["rows"] == [rows[0]] and scoped["filters"]["scope"] == ["Session"]
    assert scoped["filters"]["search_applied"]
    for filters in [dict(search="PRIVATE_SEARCH"), dict(providers=["other"]), dict(clients=["claude"]),
                    dict(scope=[{"Agent": "other"}]), dict(models=[["other", model]])]:
        empty = compare(**filters)["report"]
        assert empty["rows"] == empty["unavailable"] == []
    for filters, flags in [({}, []), (dict(query, models=[["openai", model], ["other", model]]), []),
                           (dict(query, models=[["unknown", model]]), []), (query, ["--compare-components"]),
                           (query, ["--all"]), (dict(query, scope=[{"Day": "2026-12-10"}]), []),
                           (dict(query, models=[["openai", "ns/sk-PRIVATE_SEARCH"]]), [])]:
        result = subprocess.run([*command, flag, "--query", json.dumps(filters), *flags],
                                env=env, capture_output=True, timeout=10)
        assert result.returncode and not result.stdout and b"PRIVATE_SEARCH" not in result.stderr

    clear_fixture_history(cli, env)
    seed_usage(codex, c, [("08T03:02:00", model, usage(1000)), ("10T03:02:00", model, usage(1000))])
    seed_usage(codex, d, [("10T03:03:00", model, usage(500))])
    seed_usage(codex, e, [("08T03:04:00", model, usage(500)), ("10T03:04:00", model, usage(0)),
                          ("10T03:05:00", model, usage(None))])
    seed_usage(codex, f, [("08T03:06:00", model, usage(500)), ("10T03:06:00", model, usage(0, 0))])
    seed_usage(codex, g, [("08T03:07:00", model, usage(0)), ("10T03:07:00", model, usage(0))])
    seed_usage(codex, "PRIVATE SESSION", [("08T03:08:00", model, usage(500))])

    def check(leader, missing, *flags):
        doc = compare(*flags)
        assert doc["status"] == "ready" and not doc["local_fallback"]
        report = doc["report"]
        assert report["previous_unattributed_records"] == 1 and report["current_unattributed_records"] == 0
        assert report["rows"][0] == dict(client="codex", session_ref=reference(leader), previous=expected(800),
                                         current=expected(0), delta_percentage_points=-80), report
        assert report["rows"][1:] == sorted([
            dict(client="codex", session_ref=reference(thread), previous=expected(n),
                 current=expected(n), delta_percentage_points=0) for thread, n in [(c, 1000), (g, 0)]
        ], key=lambda row: row["session_ref"]), report
        unavailable = {r["session_ref"]: r for r in report["unavailable"]}
        assert set(unavailable) == {reference(t) for t in [missing, d, e, f]}, report
        for thread in [missing, d, e, f]:
            row = unavailable[reference(thread)]
            assert row["delta_percentage_points"] is None
            side = row["previous" if thread == d else "current"]
            assert side["cache_read_percent"] is side["eligible_input_tokens"] is side["cache_read"] is None
        assert unavailable[reference(e)]["current"]["records"] == 2
        text = " ".join(read().split())
        assert f"80.00% 0.00% -80.00 pp 200 → 1000 800 → 0 1000 → 1000 ref={reference(leader)}" in text, text
        assert "100.00% 100.00% +0.00 pp 0 → 0" in text and "0.00% 0.00% +0.00 pp 1000 → 1000" in text
        assert f"80.00% — — 200 → 1000 800 → — 1000 → — ref={reference(missing)}" in text.split("Unavailable (unranked):")[1]
        assert "— 50.00% —" in text and text.count("50.00% — — 500 →") == 2, text
        for thread in [a, b]:
            scope = [{"Session": ["codex", thread]}]
            total = compare(mode="--compare-sessions", scope=scope)["report"]["total"]
            assert total == dict(previous=1010, current=1010, delta=0), total
            pooled = compare(mode="--compare-components", scope=scope)["report"]
            assert pooled["total"] == total
            known = thread == leader
            assert pooled["cache_read_share"] == dict(previous_percent=80, current_percent=0 if known else None,
                                                       delta_percentage_points=-80 if known else None)
        return doc["collected_at_ms"]

    # Change only field presence. No history reset between these two scans.
    for leader, missing in [(a, b), (b, a)]:
        for i, thread in enumerate([a, b]):
            seed_usage(codex, thread, [(f"08T03:0{i}:00", model, usage(800)),
                                       (f"10T03:0{i}:00", model, usage(0 if thread == leader else None))])
        revision = check(leader, missing, "--refresh", "--wait", "15")
        assert check(leader, missing, "--refresh", "--wait", "15") > revision
        print(f"Session cache: {'A' if leader == a else 'B'} ranked 80% to 0% (-80 pp), omission unranked, "
              "1000 input and 1010 total on each side. Repeat scan, text, JSON and privacy passed.", flush=True)
    revision = compare()["collected_at_ms"]

    def verify_restored():
        assert check(b, a) == revision
        print("Restored session cache without source logs at the same revision. B ranked -80 pp, measured 0 pp "
              "preserved, omission, partial, empty input and one-sided data unranked.", flush=True)

    return verify_restored


def exercise_session_averages(cli, env, codex):
    """Vary session count and concentration independently in the bundled CLI."""
    model = "gpt-5"
    query = dict(period={"Custom": ["2026-12-10", "2026-12-11"]}, clients=["codex"],
                 models=[["openai", model]])
    command = [cli, "usage", "dashboard", "--compare-session-averages"]
    threads = [THREAD[:-1] + str(i) for i in range(1, 6)]

    def read(*flags, **filters):
        args = [*command, "--query", json.dumps(dict(query, **filters)), *flags]
        raw = subprocess.check_output(args, env=env, timeout=20).decode()
        assert all(s not in raw for s in [*threads, "PRIVATE SESSION", "private-workspace",
                                           "PRIVATE_SEARCH", "session_ref", "private-zero"])
        return raw

    def compare(*flags, **filters):
        return json.loads(read("--json", *flags, **filters))

    def change(a, b):
        return dict(previous=a, current=b, delta=b-a if a is not None and b is not None else None)

    for count, mean in [(5, 500), (4, 625)]:
        for i, thread in enumerate(threads[:4]):
            write_rollout(codex, thread, [
                ("07T14:59:59", model, 9000),
                (f"07T15:00:0{i}", model, 200),
                (f"09T14:59:5{i+6}", model, 300),
                (f"09T15:00:0{i}", model, 150),
                (f"11T14:59:5{i+6}", model, mean-150),
                ("11T15:00:00", model, 9000),
            ])
        write_rollout(codex, threads[4], [("10T03:30:00", model if count == 5 else "gpt-5-mini", 500)])
        doc = compare("--refresh", "--wait", "15")
        assert doc["comparison"] == "session_averages" and doc["version"] == 1
        assert doc["status"] == "ready" and not doc["local_fallback"] and doc["collected_at_ms"]
        assert doc["timezone"] == "Asia/Seoul" and doc["previous_dates"] == ["2026-12-08", "2026-12-09"]
        assert doc["current_dates"] == query["period"]["Custom"] and doc["filters"]["models"] == query["models"]
        expected = dict(sessions=change(4, count), attributed_tokens=change(2000, 2500),
                        tokens_per_session=change(500, mean), median_tokens_per_session=change(500, mean),
                        largest_session_share_percent=change(25, 100/count), unattributed_tokens=change(0, 0))
        assert doc["report"] == expected, doc
        text = " ".join(read().split())
        assert all(s in text for s in ["2026-12-08", "2026-12-11", "Asia/Seoul", "codex", "openai", model,
                                       f"4 {count} {count-4:+} Distinct attributed sessions",
                                       "2000 2500 +500 Attributed tokens",
                                       f"500.00 {mean:.2f} {mean-500:+.2f} Tokens per attributed session",
                                       "0 0 +0 Unattributed tokens (excluded)"]), text
        if count == 5:
            new = compare(search=threads[4])["report"]
            assert new["sessions"] == change(None, 1) and new["tokens_per_session"] == change(None, 500)
            assert new["median_tokens_per_session"] == change(None, 500)
            assert new["largest_session_share_percent"] == change(None, 100)
        print(f"Session averages: openai/{model} 2000 -> 2500, sessions 4 -> {count}, "
              f"tokens/session 500 -> {mean} ({mean-500:+}).", flush=True)

    # The events helper drops the unsafe session key while preserving measured usage.
    write_rollout(codex, "PRIVATE SESSION", [("08T09:19:00", model, 75), ("10T09:22:45", model, 125)])
    mixed = compare("--refresh", "--wait", "15")
    assert mixed["report"] == dict(expected, unattributed_tokens=change(75, 125)), mixed
    assert "75 125 +50 Unattributed tokens (excluded)" in " ".join(read().split())
    unknown = compare(scope=[{"Session": ["codex", None]}])["report"]
    assert unknown == dict(sessions=change(0, 0), attributed_tokens=change(0, 0),
                           tokens_per_session=change(None, None), median_tokens_per_session=change(None, None),
                           largest_session_share_percent=change(None, None), unattributed_tokens=change(75, 125)), unknown
    scoped = compare(search=THREAD, providers=["openai"], scope=[{"Session": ["codex", THREAD]}])
    assert scoped["filters"]["search_applied"] and scoped["filters"]["scope"] == ["Session"]
    assert scoped["report"]["sessions"] == change(1, 1) and scoped["report"]["attributed_tokens"] == change(500, 625)
    for filters in [dict(search="PRIVATE_SEARCH"), dict(clients=["claude"]), dict(providers=["other"])]:
        assert compare(**filters)["report"] == {key: change(None, None) for key in expected}
    for filters, flags in [({}, []), (dict(query, models=[["openai", model], ["other", model]]), []),
                           (dict(query, models=[["unknown", model]]), []), (query, ["--compare-sessions"]),
                           (query, ["--all"]), (dict(query, scope=[{"Day": "2026-12-10"}]), []),
                           (dict(query, models=[["openai", "ns/sk-PRIVATE_SEARCH"]]), [])]:
        result = subprocess.run([*command, "--query", json.dumps(filters), *flags],
                                env=env, capture_output=True, timeout=10)
        assert result.returncode and not result.stdout and b"PRIVATE_SEARCH" not in result.stderr, result

    # Preserve both the excluded tokens and the fifth session on another model.
    clear_fixture_history(cli, env)
    for i, amount in enumerate([500, 500, 500, 1000]):
        write_rollout(codex, threads[i], [
            ("07T14:59:59", model, 9000),
            (f"07T15:00:0{i}", model, 625),
            (f"09T15:00:0{i}", model, 200),
            (f"11T14:59:5{i+6}", model, amount-200),
            ("11T15:00:00", model, 9000),
        ])
    doc = compare("--refresh", "--wait", "15", sort="Name")
    assert doc["status"] == "ready" and not doc["local_fallback"]
    assert doc["report"] == dict(sessions=change(4, 4), attributed_tokens=change(2500, 2500),
                                 tokens_per_session=change(625, 625), median_tokens_per_session=change(625, 500),
                                 largest_session_share_percent=change(25, 40), unattributed_tokens=change(75, 125)), doc
    text = " ".join(read().split())
    assert "625.00 500.00 -125.00 Median tokens per attributed session" in text, text
    assert "25.00% 40.00% +15.00 pp Largest session share of attributed tokens" in text, text
    print("Session distribution: 2500 attributed tokens, 4 sessions and mean 625 in both periods, "
          "median 625 -> 500, largest share 25% -> 40% (+15 pp), excluded 75 -> 125.", flush=True)

    clear_fixture_history(cli, env)
    for i, amount in enumerate([501, 500, 750, 29]):
        write_rollout(codex, threads[i], [
            (f"08T08:00:0{i}", model, amount),
            (f"10T08:00:0{i}", model if i < 3 else "gpt-5-mini", amount),
        ])
    # The Claude reader retains an explicit all-zero token measurement.
    zero = dict(type="assistant", sessionId="private-zero", uuid="row-zero", timestamp="2026-12-10T10:00:00Z",
                requestId="reply-zero", message=dict(role="assistant", id="msg-zero", model="claude-sonnet-4-6",
                                                     usage=dict(input_tokens=0, output_tokens=0)))
    put(codex.parents[2]/".claude/projects/private-workspace/private-zero.jsonl", json.dumps(zero)+"\n")
    report = compare("--refresh", "--wait", "15")["report"]
    assert report["sessions"] == change(4, 3) and report["median_tokens_per_session"] == change(500.5, 501), report
    claude = dict(clients=["claude"], models=[["anthropic", "claude-sonnet-4-6"]])
    measured = compare(**claude)["report"]
    assert measured["sessions"] == change(None, 1) and measured["attributed_tokens"] == change(None, 0), measured
    assert measured["median_tokens_per_session"] == change(None, 0), measured
    assert measured["largest_session_share_percent"] == change(None, None), measured
    text = " ".join(read(**claude).split())
    assert "— 0.00 — Median tokens" in text and "— — — Largest session share" in text, text
    print("Packaged session comparison passed repeated events, local boundaries, model filters, fractional and odd "
          "medians, single sessions, zero denominator, missing data, exclusions and privacy.")


def exercise(package, bins, root):
    home = root / "profile"
    stamp = "2026-11-01T16:30:00Z"  # November 2 in the CLI's display zone.
    config = logs(home, times=[stamp])  # Includes a second client to exercise query filtering.
    codex = home / f".codex/sessions/rollout-2026-11-01T03-59-00-{THREAD}.jsonl"

    def seed(tokens):
        rows = [
            dict(type="session_meta", payload=dict(id=THREAD, cwd=str(home / "synthetic"),
                                                   model_provider="openai")),
            dict(type="turn_context", timestamp=stamp, payload=dict(model="gpt-5")),
            dict(type="event_msg", timestamp=stamp, payload=dict(type="token_count", info=dict(
                last_token_usage=dict(input_tokens=tokens - 30, output_tokens=30)))),
        ]
        put(codex, "".join(json.dumps(row) + "\n" for row in rows))

    gate = root / "gate"
    gate.mkdir()
    helpers = root / "helpers"
    helpers.mkdir()
    shutil.copy2(bins / ("tokscale" + EXE), helpers)
    subprocess.run(["rustc", "--edition=2024", ROOT / "fixtures/usage_events_gate.rs",
                    "-o", helpers / ("aitm-usage-events" + EXE)], check=True, timeout=60)
    env = {name: os.environ[name] for name in ("PATH", "SystemRoot", "WINDIR") if name in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), APPDATA=str(home / "AppData/Roaming"),
               LOCALAPPDATA=str(home / "AppData/Local"), TMPDIR=str(root), TEMP=str(root), TMP=str(root),
               TZ="Asia/Seoul", AITM_HOME=str(root / "data"), AITM_AUTO_DISCOVERY="0",
               AITM_TOKSCALE="1", AITM_TOKSCALE_HOME=str(home),
               AITM_TOKSCALE_BIN=str(helpers / ("tokscale" + EXE)), AITM_TEST_SCAN_GATE=str(gate),
               AITM_TEST_REAL_EVENTS=str(bins / ("aitm-usage-events" + EXE)),
               **dict.fromkeys(("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"), "http://127.0.0.1:1"))
    cli = bins / ("aitm" + EXE)
    version = json.loads((package / "extension/manifest.json").read_text())["version"]
    assert subprocess.check_output([cli, "--version"], env=env, timeout=10).decode().strip() == f"aitm {version}"
    print(f"Packaged CLI and extension match version {version}.", flush=True)
    query = ["--query", json.dumps({"period": {"Custom": ["2026-11-02", "2026-11-02"]},
                                    "group": "Hour", "clients": ["codex"]})]
    dashboard = [cli, "usage", "dashboard", *query]

    def run(*args):
        return subprocess.run([*dashboard, *args], env=env, capture_output=True, timeout=15)

    def report(result):
        assert result.returncode == 0, result.stderr
        assert result.stdout.count(b"\n") == 1, result.stdout
        return json.loads(result.stdout)

    def fail(result, message):
        assert result.returncode != 0 and result.stdout == b"", result
        assert message in result.stderr, result.stderr

    def ready(value, tokens, previous=0):
        assert value["version"] == 1 and value["status"] == "ready", value
        assert value["local_fallback"] is False and value["collected_at_ms"] > previous, value
        assert value["timezone"] == "Asia/Seoul" and value["report"]["summary"]["tokens"] == tokens, value
        row, = value["report"]["rows"]
        assert row["key"] == {"Hour": ["2026-11-02", 1, 32400]}, row
        return value["collected_at_ms"]

    def until(predicate):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if result := predicate():
                return result
            time.sleep(.025)
        raise AssertionError("Timed out waiting for package fixture")

    def ordinary_ready():
        value = report(run())
        return value if value["status"] == "ready" else None

    def scans(expected):
        actual = sorted(int(path.stem) for path in gate.glob("*.started"))
        assert actual == list(range(1, expected + 1)), actual

    def release(n):
        (gate / f"{n}.release").touch()

    with subprocess.Popen([bins / ("aitm-daemon" + EXE)], env=env, stdin=subprocess.DEVNULL) as daemon:
        try:
            until(lambda: subprocess.run([cli, "snapshot"], env=env, capture_output=True,
                                         timeout=5).returncode == 0)
            for args, message in [(("--wait", "1"), b"requires --refresh"),
                                  (("--refresh", "--wait"), b"1 to 240"),
                                  (("--refresh", "--wait", "0"), b"1 to 240"),
                                  (("--refresh", "--wait", "241"), b"1 to 240"),
                                  (("--refresh", "--wait", "1.5"), b"1 to 240"),
                                  (("--refresh", "--wait", "1", "--wait", "2"), b"specified once"),
                                  (("--refresh", "--wait", "1", "--query", '{"bad":true}'), b"unknown field")]:
                fail(run(*args), message)
            scans(0)

            seed(183)
            release(1)
            cold = ready(report(run("--refresh", "--wait", "10")), 183)
            scans(1)

            seed(392)
            with subprocess.Popen([*dashboard, "--refresh", "--wait", "10"], env=env,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as waiting:
                try:
                    until(lambda: (gate / "2.started").is_file())
                    try:
                        waiting.communicate(timeout=.4)
                    except subprocess.TimeoutExpired:
                        pass
                    else:
                        raise AssertionError("The waiting command exited while its scan was held")
                    cached = report(run())
                    assert cached["status"] == "scanning" and cached["collected_at_ms"] == cold, cached
                    assert cached["report"]["summary"]["tokens"] == 183, cached
                    release(2)
                    stdout, stderr = waiting.communicate(timeout=10)
                    after = ready(report(subprocess.CompletedProcess(waiting.args, waiting.returncode, stdout, stderr)),
                                  392, cold)
                finally:
                    if waiting.poll() is None:
                        waiting.kill()
            assert report(run())["status"] == "ready"
            scans(2)
            print(f"Held packaged CLI pending for 0.4s, then Ready 392 with Asia/Seoul filters "
                  f"and a newer revision ({cold} to {after}). Exactly one helper scan ran.", flush=True)

            seed(496)
            release(3)
            healthy = ready(report(run("--refresh", "--wait", "10")), 496, after)
            scans(3)

            seed(588)
            cached = report(run("--refresh"))
            assert cached["status"] == "scanning" and cached["collected_at_ms"] == healthy, cached
            assert cached["report"]["summary"]["tokens"] == 496 and report(run()) == cached, cached
            release(4)
            after = ready(until(ordinary_ready), 588, healthy)
            scans(4)

            seed(601)
            start = time.monotonic()
            fail(run("--refresh", "--wait", "1"), b"usage refresh timed out")
            elapsed = time.monotonic() - start
            assert .9 <= elapsed < 5, elapsed
            scans(5)
            release(5)
            previous = until(ordinary_ready)
            ready(previous, 601, after)

            (gate / "6.fail").touch()
            release(6)
            fail(run("--refresh", "--wait", "10"), b"usage refresh failed")
            failed = report(run())
            assert failed == dict(previous, status="failed"), failed
            scans(6)
            print(f"Passed cold and healthy waits, non-wait cached reads, argument validation, "
                  f"{elapsed:.2f}s timeout, and failed refresh with retained last-good data.", flush=True)
        finally:
            for started in gate.glob("*.started"):
                (gate / f"{started.stem}.fail").touch()
                release(started.stem)
            daemon.terminate()
            try:
                daemon.wait(timeout=5)
            except subprocess.TimeoutExpired:
                daemon.kill()

    exercise_subscription_freshness(bins, root, env, until)

    # Restart from the extracted ZIP with the warm profile. Use the real
    # sibling helper, without the gate or an explicit binary override.
    for name in ("AITM_TOKSCALE_BIN", "AITM_TEST_SCAN_GATE", "AITM_TEST_REAL_EVENTS"):
        env.pop(name)
    settings = config / "settings.json"
    original = settings.read_bytes()
    other = root / "other profile"
    env.update(HOME=str(other), USERPROFILE=str(other), APPDATA=str(other / "AppData/Roaming"),
               LOCALAPPDATA=str(other / "AppData/Local"), ORCA_DATA_DIR=str(orca_session_root(other).parent))
    for profile, tokens in [(home, 100), (other, 900)]:
        antigravity_db(orca_session_root(profile) / "old/conversations/neon.db", [
            (1797346799, "gemini-4-neon", "Gemini 4 Neon (XHigh)", f"response-{tokens}", tokens),
        ])  # Dec 15 at 23:59:59 in Seoul.
    dashboard = [cli, "usage", "dashboard", "--query", json.dumps({
        "period": {"Custom": ["2026-12-15", "2026-12-15"]}, "group": "Model",
    })]
    with subprocess.Popen([bins / ("aitm-daemon" + EXE)], env=env, stdin=subprocess.DEVNULL) as daemon:
        try:
            until(lambda: subprocess.run([cli, "snapshot"], env=env, capture_output=True,
                                         timeout=5).returncode == 0)
            for _ in range(2):
                assert report(run("--refresh"))["status"] == "scanning"
                value = until(ordinary_ready)
                assert not value["local_fallback"] and value["timezone"] == "Asia/Seoul"
                row, = value["report"]["rows"]
                assert row["key"] == {"Model": ["google", "gemini-4-neon"]}, row
                assert (row["tokens"], row["sessions"], row["messages"]) == (112, 1, 1), row
            exercise_model_changes(cli, env, codex)
            exercise_model_cache(cli, env, codex)
            clear_fixture_history(cli, env)
            exercise_session_changes(cli, env, codex)
            clear_fixture_history(cli, env)
            exercise_component_changes(cli, env, codex)
            clear_fixture_history(cli, env)
            exercise_session_averages(cli, env, codex)
            verify_restored = exercise_session_cache(cli, env, codex)
            assert settings.read_bytes() == original
            print("Bundled helper found historical Orca Neon usage twice in the selected profile only.")
        finally:
            daemon.terminate()

    shutil.rmtree(codex.parent)
    with subprocess.Popen([bins / ("aitm-daemon" + EXE)], env=env, stdin=subprocess.DEVNULL) as daemon:
        try:
            until(lambda: subprocess.run([cli, "snapshot"], env=env, capture_output=True,
                                         timeout=5).returncode == 0)
            verify_restored()
            exercise_session_components(cli, env, codex)
            shutil.rmtree(codex.parent)
            exercise_model_components(cli, env, codex)
        finally:
            daemon.terminate()


def main(archive):
    with tempfile.TemporaryDirectory(prefix="aitm-wait-", dir=None if EXE else "/tmp") as temp:
        root = Path(temp).resolve()
        if EXE:
            package = root / "package"
            with zipfile.ZipFile(archive) as bundle:
                bundle.extractall(package)
            bins = package
        else:
            subprocess.run(["ditto", "-x", "-k", archive, root], check=True)
            package = root / "AITM"
            app = package / "AITM.app"
            subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
            bins = app / "Contents/MacOS"
        for name in ("aitm", "aitm-daemon", "aitm-desktop", "aitm-usage-events", "tokscale", "abtop"):
            with (bins / (name + EXE)).open("rb") as binary:
                digest = hashlib.file_digest(binary, "sha256").hexdigest()
            print(f"Packaged {name + EXE} SHA-256 {digest}", flush=True)
        exercise(package, bins, root)
        with archive.open("rb") as data:
            digest = hashlib.file_digest(data, "sha256").hexdigest()
        print(f"Passed usage refresh wait and subscription freshness acceptance for {archive.name} (ZIP SHA-256 {digest}).")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
