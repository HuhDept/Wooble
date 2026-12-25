"""Compare Wooble and Chrome with fresh, headless local-fixture sessions on Windows."""

import argparse
import json
import os
import queue
import re
import subprocess
import threading
import time
from pathlib import Path

import psutil


FIXTURE = "data:text/html,<title>Wooble fixture</title><main><h1>Browser fixture</h1><p>A static local document for the headless resource measurement.</p></main>"
HEAVY_FIXTURE = (
    "data:text/html,<!doctype html><title>Wooble heavy fixture</title>"
    "<style>body{margin:0;font:14px sans-serif}.card{padding:6px;border-bottom:1px solid %23ddd}</style>"
    "<canvas id='c' width='640' height='360'></canvas><div id='feed'></div>"
    "<script>"
    "window.__payload = new Uint8Array(4 * 1024 * 1024);"
    "for (let i = 0; i < window.__payload.length; i += 4096) window.__payload[i] = i & 255;"
    "const ctx = document.getElementById('c').getContext('2d');"
    "if (ctx) { ctx.fillStyle = '%233366ff'; ctx.fillRect(0, 0, 640, 360); }"
    "const frag = document.createDocumentFragment();"
    "for (let i = 0; i < 15000; i++) { const d = document.createElement('div'); d.className='card'; d.innerHTML = '<b>Feed item %23' + i + '</b> <span>by <i>user ' + i %25 97 + '</i></span>'; frag.appendChild(d); }"
    "document.getElementById('feed').appendChild(frag);"
    "window.__state = Array.from({ length: 150000 }, (_, i) => ({ id: i, name: 'item ' + i, tags: [i, i + 1] }));"
    "for (let i = 0; i < 40; i++) JSON.parse(JSON.stringify(window.__state.slice(0, 20000)));"
    "document.title = 'Wooble heavy ready';"
    "</script>"
)
NO_WINDOW = subprocess.CREATE_NO_WINDOW


def process_tree(pid):
    try:
        root = psutil.Process(pid)
        return [root, *root.children(recursive=True)]
    except (psutil.NoSuchProcess, psutil.AccessDenied):
        return []


def cpu_times(processes):
    samples = {}
    for process in processes:
        try:
            times = process.cpu_times()
            samples[process.pid] = times.user + times.system
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            pass
    return samples


def gpu_time(pids):
    command = (
        "Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine "
        "| Select-Object Name,UtilizationPercentage | ConvertTo-Json -Compress"
    )
    try:
        output = subprocess.run(
            ["powershell", "-NoProfile", "-Command", command],
            capture_output=True,
            text=True,
            check=True,
            timeout=10,
            creationflags=NO_WINDOW,
        ).stdout.strip()
        engines = json.loads(output) if output else []
    except (subprocess.SubprocessError, ValueError):
        return None
    if engines is None:
        return 0
    if isinstance(engines, dict):
        engines = [engines]
    return sum(
        util
        for engine in engines
        if isinstance(engine, dict)
        and isinstance(name := engine.get("Name"), str)
        and (util := engine.get("UtilizationPercentage")) is not None
        and (match := re.match(r"pid_(\d+)_", name))
        and int(match[1]) in pids
    )


def sample(pid):
    time.sleep(2)
    earlier = cpu_times(process_tree(pid))
    start = time.monotonic()
    time.sleep(2)
    processes = process_tree(pid)
    later = cpu_times(processes)
    elapsed = time.monotonic() - start
    rss = 0
    uss = 0
    private = 0
    for process in processes:
        try:
            full = process.memory_full_info()
            rss += full.rss
            uss += full.uss
            private += full.private
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            try:
                rss += process.memory_info().rss
            except psutil.NoSuchProcess:
                pass
    cpu = sum(later[pid] - earlier[pid] for pid in earlier.keys() & later.keys())
    return {
        "rss_mib": round(rss / 1024**2, 1),
        "uss_mib": round(uss / 1024**2, 1),
        "private_mib": round(private / 1024**2, 1),
        "cpu_pct": round(100 * cpu / elapsed / (os.cpu_count() or 1), 2),
        "gpu_engine_pct": gpu_time(set(later)),
    }


def stop(process):
    tree = process_tree(process.pid)
    for entry in reversed(tree[1:]):
        try:
            entry.terminate()
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            pass
    if process.poll() is None:
        process.terminate()
    try:
        process.wait(timeout=30)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=5)
    _, alive = psutil.wait_procs(tree[1:], timeout=5)
    for entry in alive:
        try:
            entry.kill()
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            pass
    if process.stdout is not None:
        process.stdout.close()


def wooble(executable, count, heavy=False):
    start = time.monotonic()
    flag = f"--benchmark-heavy={count}" if heavy else f"--benchmark-fixture={count}"
    process = subprocess.Popen(
        [str(executable), flag],
        stdout=subprocess.PIPE,
        text=True,
        creationflags=NO_WINDOW,
    )
    lines = queue.Queue()
    threading.Thread(target=lambda: lines.put(process.stdout.readline()), daemon=True).start()
    try:
        line = lines.get(timeout=30).split()
        if len(line) != 3 or line[0] != "READY" or int(line[2]) != count:
            raise RuntimeError(f"Unexpected Wooble benchmark output: {line!r}")
        startup = round((time.monotonic() - start) * 1000)
        return {"ready_ms": startup, **sample(process.pid)}
    finally:
        stop(process)


def wooble_windowed(executable):
    start = time.monotonic()
    process = subprocess.Popen(
        [str(executable), "--benchmark-window"],
        stdout=subprocess.PIPE,
        text=True,
    )
    lines = queue.Queue()
    threading.Thread(target=lambda: lines.put(process.stdout.readline()), daemon=True).start()
    try:
        line = lines.get(timeout=30).split()
        if len(line) != 2 or line[0] != "WINDOW_READY":
            raise RuntimeError(f"Unexpected Wooble windowed output: {line!r}")
        wall_ms = round((time.monotonic() - start) * 1000)
        return {
            "mode": "windowed-start",
            "ready_ms": wall_ms,
            "in_proc_ready_ms": int(line[1]),
            **sample(process.pid),
        }
    finally:
        stop(process)


def chrome(executable, count, heavy=False):
    from playwright.sync_api import sync_playwright

    fixture = HEAVY_FIXTURE if heavy else FIXTURE
    with sync_playwright() as playwright:
        start = time.monotonic()
        browser = playwright.chromium.launch(
            executable_path=str(executable),
            headless=True,
            args=["--no-first-run", "--no-default-browser-check", "--disable-background-networking"],
        )
        try:
            context = browser.new_context()
            page = context.new_page()
            page.goto(fixture, wait_until="load")
            for index in range(1, count):
                context.new_page().goto(f"{fixture}#{index}", wait_until="load")
            page.bring_to_front()
            startup = round((time.monotonic() - start) * 1000)
            session = browser.new_browser_cdp_session()
            processes = session.send("SystemInfo.getProcessInfo")["processInfo"]
            pid = next(process["id"] for process in processes if process["type"] == "browser")
            return {"ready_ms": startup, **sample(pid)}
        finally:
            browser.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--wooble", type=Path, default=Path("target/release/wooble.exe"))
    parser.add_argument("--chrome", type=Path, required=False)
    parser.add_argument("--windowed", action="store_true", help="Measure cold windowed wooble://start launch and idle UI KPIs")
    parser.add_argument("--heavy", action="store_true", help="Use realistic heavy SPA/DOM/JS-heap fixture instead of static HTML")
    parser.add_argument("--runs", type=int, default=1, help="Repeat count for windowed benchmark")
    parser.add_argument("--max-private-mib", type=float, help="Only run Wooble with one tab and fail above this limit")
    args = parser.parse_args()
    if args.max_private_mib is not None:
        result = wooble(args.wooble.resolve(), 1, heavy=args.heavy)
        print(json.dumps(result))
        if result["private_mib"] > args.max_private_mib:
            raise SystemExit(f"Private memory {result['private_mib']} MiB is over the limit of {args.max_private_mib} MiB")
        return
    if args.windowed:
        for run in range(1, args.runs + 1):
            print(json.dumps({"browser": "Wooble", "run": run, **wooble_windowed(args.wooble.resolve())}), flush=True)
        if not args.chrome:
            return
    if not args.chrome:
        parser.error("--chrome is required unless --windowed is specified")
    for count in (1, 10, 30):
        for name, benchmark, path in (
            ("Wooble", wooble, args.wooble),
            ("Chrome", chrome, args.chrome),
        ):
            print(
                json.dumps(
                    {
                        "browser": name,
                        "tabs": count,
                        "fixture": "heavy" if args.heavy else "static",
                        **benchmark(path.resolve(), count, heavy=args.heavy),
                    }
                ),
                flush=True,
            )


if __name__ == "__main__":
    main()
