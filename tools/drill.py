#!/usr/bin/env python3
"""Exercise the running Loam console with an isolated experiment workspace."""

import argparse
import http.cookiejar
import io
import json
import re
import tarfile
import time
import urllib.error
import urllib.parse
import urllib.request


class Console:
    def __init__(self, url):
        self.url = url.rstrip("/")
        cookies = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(
            urllib.request.HTTPCookieProcessor(cookies)
        )
        self.html = self.request("/").decode()
        self.token = re.search(r'<meta name="csrf-token" content="([^"]+)"', self.html)[1]

    def request(self, path, body=None):
        headers = {"Accept": "application/json"}
        if body is not None:
            headers.update(
                {"Content-Type": "application/json", "X-CSRF-Token": self.token}
            )
        request = urllib.request.Request(
            self.url + path,
            data=json.dumps(body).encode() if body is not None else None,
            headers=headers,
        )
        try:
            with self.opener.open(request, timeout=50) as response:
                return response.read()
        except urllib.error.HTTPError as error:
            reason = error.read().decode()[:500]
            raise RuntimeError(f"{path}: HTTP {error.code}: {reason}") from error

    def read(self, path):
        return json.loads(self.request(path))

    def act(self, action, **fields):
        return json.loads(self.request("/api/action", {"action": action, **fields}))

    def frame(self):
        frame = self.read("/api/state")
        assert sum(frame["headcount"].values()) == frame["drops"], frame
        return frame

    def wait(self, check, timeout=36):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            frame = self.frame()
            if check(frame):
                return frame
            time.sleep(0.15)
        raise AssertionError(f"condition timed out: {frame['latest_event']} {frame['headcount']}")

    def restart(self, mode="tenant", ship_every=5):
        self.act("reset", mode=mode, ship_every=ship_every)
        return self.wait(lambda f: all(p["ready"] for p in f["plots"]))

    def leaves(self, plot, limit=19):
        ids = []
        cursor = None
        while True:
            query = f"limit={limit}"
            if cursor:
                query += "&after=" + urllib.parse.quote(cursor, safe="")
            page = self.read(f"/api/plots/{plot}/rake?{query}")
            ids.extend(leaf["id"] for leaf in page["leaves"])
            cursor = page["after"]
            if not cursor:
                return ids

    def selected(self, plot):
        return self.read(f"/api/plots/{plot}")

    def drop(self, plot, amount=1):
        result = self.act("drop", plot=plot, amount=amount)
        return list(range(result["first"], result["first"] + amount))


def check_asset(url, page, attribute, mime, marker):
    path = re.search(rf'{attribute}="(/static/[^"]+)"', page)[1]
    with urllib.request.urlopen(url.rstrip("/") + path, timeout=5) as response:
        assert mime in response.headers.get_content_type(), path
        assert marker in response.read(), path


def pair(frame):
    return tuple(next(p["plot"] for p in frame["plots"] if p["host"] == host)
                 for host in ("host-a", "host-b"))


def completion(host):
    return lambda frame: not frame["recovering"] and any(
        p["host"] == host and p["ready"] for p in frame["plots"]
    )


def crash_drill(console, repetitions):
    examples = []
    for _ in range(repetitions):
        a, _ = pair(console.restart())
        durable = console.drop(a, 3)
        console.act("ship", plot=a)
        unshipped = console.drop(a, 2)
        console.act("kill")
        kill_completed_ms = time.time_ns() // 1_000_000
        recovered = console.wait(completion("host-c"))
        observed = console.leaves(a)
        losses = recovered["losses"]
        observed_lost = sorted(entry["id"] for entry in losses)
        assert set(observed_lost) <= set(unshipped), losses
        assert sorted(observed + observed_lost) == durable + unshipped
        assert all(
            loss["last_generation_ms"]
            and loss["last_write_ms"] >= loss["last_generation_ms"]
            and 0 <= kill_completed_ms - loss["last_write_ms"] <= 5000
            for loss in losses
        ), losses
        examples.append(len(losses))
    print("Kill loss counts across runs:", examples, flush=True)


def frost_and_drift(console):
    a, b = pair(console.restart(ship_every=30))
    moving = console.drop(b)[0]
    console.act("ship", plot=b)
    console.act("drift", id=moving, to=a)
    immediate = console.frame()
    assert immediate["headcount"]["airborne"] == 1
    assert moving in console.leaves(b) and moving in console.leaves(a)
    console.act("kill")
    console.wait(completion("host-c"))
    assert moving in console.leaves(b) and moving not in console.leaves(a)
    assert not console.frame()["losses"]

    console.act("drift", id=moving, to=a)
    console.act("ship", plot=a)
    console.wait(lambda f: f["headcount"]["airborne"] == 0)
    assert moving in console.leaves(a) and moving not in console.leaves(b)
    clean = console.drop(a)
    console.act("failback")
    console.wait(completion("host-a"))
    assert console.leaves(a) == [moving] + clean

    console.act("freeze")
    console.wait(completion("host-c"))
    probe = console.act("thaw")
    assert probe["status"] == 421
    assert console.leaves(a) == [moving] + clean
    console.act("failback")
    console.wait(completion("host-a"))
    assert console.leaves(a) == [moving] + clean
    serving = console.read("/api/notebook/serves")
    assert serving["served_plot_epochs"] >= 3 and serving["overlaps"] == 0, serving
    print("Drift, destination loss, clean drain, frozen ship and failback passed.", flush=True)


def local_features(console):
    check_asset(console.url, console.html, "href", "text/css", b".masthead")
    check_asset(console.url, console.html, "src", "javascript", b"EventSource")
    a, _ = pair(console.restart(ship_every=30))
    first = console.drop(a, 28)
    console.act("ship", plot=a)
    second = console.drop(a, 4)
    replica = console.act("ship", plot=a)
    assert replica["reused"] > 0, replica
    assert console.leaves(a) == first + second
    assert console.selected(a)["soil"]["files"]
    console.act("compact", plot=a)
    assert console.read("/api/notebook/audit")["reshipped_sst_bytes"] == 0
    assert console.read("/api/notebook/timeline")["entries"]
    first_audit = console.read("/api/notebook/audit")
    assert first_audit == console.read("/api/notebook/audit")
    time.sleep(2.1)
    assert console.read("/api/notebook/audit")["counted_at_ms"] > first_audit["counted_at_ms"]
    console.request("/api/notebook/view", {"view": "owners"})
    assert console.read("/api/notebook/view")["view"] == "owners"
    with console.opener.open(console.url + "/notebook/download", timeout=10) as download:
        assert download.headers.get_content_type() == "application/gzip"
        assert download.headers.get_filename() == "loam-notebook.tar.gz"
        archive = download.read()
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as checkpoint:
        assert "notebook/CURRENT" in checkpoint.getnames()
    print("Census pages, cache expiry, sessions, soil and checkpoint passed.", flush=True)


def meadow(console):
    frame = console.restart("slot")
    shared = {}
    for p in frame["plots"]:
        plot = p["plot"]
        name = console.selected(plot)["database"]
        if name in shared:
            first, second = shared[name], plot
            break
        shared[name] = plot
    else:
        raise AssertionError("no plots share a slot")
    left = console.drop(first, 21)
    right = console.drop(second, 21)
    assert console.leaves(first, 4) == left
    assert console.leaves(second, 4) == right
    console.act("ship", plot=first)
    assert console.selected(first)["soil"] is None
    console.act("clear", plot=first)
    assert console.leaves(first) == []
    assert console.leaves(second) == right
    print(f"Slot scans and clear isolated two tenants in {name}.", flush=True)


def pressure(console):
    console.restart()
    console.act("fly")
    quiet = console.wait(lambda f: f["metrics"]["samples"] >= 24, timeout=90)
    console.act("gust")
    console.wait(lambda f: f["gust_ms"] > 0)
    measured = console.wait(lambda f: f["gust_ms"] == 0, timeout=60)
    console.act("pause")
    sample = {
        "quiet_p95_ms": quiet["metrics"]["tick_p95_ms"],
        "quiet_samples": quiet["metrics"]["samples"],
        "gust_p95_ms": measured["metrics"]["tick_p95_ms"],
        "gust_samples": measured["metrics"]["samples"],
        "peak_host_memtable_bytes": measured["metrics"]["peak_resident_bytes"],
        "configured_host_memtable_bytes": max(
            host["status"]["max_resident_bytes"] for host in measured["hosts"] if host["status"]
        ),
        "closes": sum(host["status"]["closes_total"] for host in measured["hosts"] if host["status"]),
        "timeouts": measured["metrics"]["timeouts"],
        "retries": measured["metrics"]["write_retries"],
        "drops": measured["drops"],
    }
    print("Pressure:", json.dumps(sample, sort_keys=True), flush=True)


def held_open_report(console, url):
    def report():
        with urllib.request.urlopen(url.rstrip("/") + "/api/report", timeout=5) as response:
            return json.load(response)

    deadline = time.monotonic() + 12
    while True:
        try:
            baseline = report()
            break
        except (OSError, urllib.error.URLError):
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.15)
    assert baseline["as_of_open_ms"] > 0 and baseline["census"]["tick"] > 0
    with urllib.request.urlopen(url.rstrip("/") + "/", timeout=5) as response:
        page = response.read().decode()
    check_asset(url, page, "src", "javascript", b"/api/report")
    plot = next(item["plot"] for item in console.frame()["plots"] if item["ready"])
    added = console.drop(plot)
    assert set(added) <= set(console.leaves(plot))
    assert report() == baseline
    print("The read-only naturalist report stayed fixed after a live notebook write.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", default="http://127.0.0.1:3000")
    parser.add_argument("--kills", type=int, default=10)
    parser.add_argument("--skip-gust", action="store_true")
    parser.add_argument("--check-reader", metavar="URL")
    parser.add_argument("--pressure-only", action="store_true")
    args = parser.parse_args()
    console = Console(args.url)
    if args.check_reader:
        held_open_report(console, args.check_reader)
        return
    if args.pressure_only:
        pressure(console)
        return
    local_features(console)
    frost_and_drift(console)
    crash_drill(console, args.kills)
    meadow(console)
    if not args.skip_gust:
        pressure(console)


if __name__ == "__main__":
    main()
