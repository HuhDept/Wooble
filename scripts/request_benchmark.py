"""Time page requests in a real Wooble window against a local server.

python scripts/request_benchmark.py target/release/wooble.exe 4 [--private]

Every run starts with an empty temporary profile. Close Wooble windows first.
"""
import http.server
import os
import queue
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

CHAIN, PARALLEL = 40, 120
PAGE = f"""<!doctype html><title>bench</title><body>waiting<script>
const get = url => fetch(url, {{cache: 'no-store'}}).then(r => r.text());
(async () => {{
  await new Promise(r => setTimeout(r, 1500));
  let start = performance.now();
  for (let i = 0; i < {CHAIN}; i++) await get('/chain' + i);
  const chain = performance.now() - start;
  start = performance.now();
  await Promise.all(Array.from({{length: {PARALLEL}}}, (_, i) => get('/parallel' + i)));
  await get('/done?chain=' + chain + '&parallel=' + (performance.now() - start));
}})()</script>""".encode()
results = queue.Queue()


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def do_GET(self):
        body = PAGE if self.path == "/" else b"x"
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)
        if self.path.startswith("/done"):
            query = urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query)
            results.put({name: float(value[0]) for name, value in query.items()})

    def log_message(self, *_):
        pass


class Server(http.server.ThreadingHTTPServer):
    def handle_error(self, *_):  # The browser is killed with open connections.
        pass


def main():
    executable, runs, flags = os.path.abspath(sys.argv[1]), int(sys.argv[2]), sys.argv[3:]
    if runs <= 0:
        raise SystemExit("runs must be >= 1")
    server = Server(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    times = {"chain": [], "parallel": []}
    try:
        for _ in range(runs):
            while True:
                try:
                    results.get_nowait()
                except queue.Empty:
                    break
            home = tempfile.mkdtemp(prefix="wooble-bench")
            browser = subprocess.Popen(
                [executable, *flags, f"http://127.0.0.1:{server.server_port}/"],
                cwd=home,
                env={**os.environ, "LOCALAPPDATA": home},
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            try:
                for name, value in results.get(timeout=25).items():
                    times[name].append(value)
            finally:
                browser.kill()
                browser.wait()
                time.sleep(0.5)
                shutil.rmtree(home, ignore_errors=True)
    finally:
        server.shutdown()
        server.server_close()
    for name, count in (("chain", CHAIN), ("parallel", PARALLEL)):
        median = statistics.median(times[name])
        print(f"{name}: {median:.0f} ms for {count} requests, {median / count:.2f} ms each; runs {[round(t) for t in times[name]]}")


main()
