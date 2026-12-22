# Local changes for Wooble

Source: servo-net 0.9.0 from crates.io (MPL-2.0), without the upstream integration tests.

Upstream writes cookies, HTTP auth and HSTS state only when Servo exits cleanly, so a crash loses
every login made since startup. The local change in resource_thread.rs also saves them every
30 seconds when they changed, through a temporary file and a rename. A failed write is logged
instead of panicking. When upgrading Servo, drop this patch if upstream saves the jar while running.

lib.rs and http_loader.rs: `set_user_agent` gives one WebView its own User-Agent for all its requests.
The table is process-wide, so it works only while Servo runs in a single process.

lib.rs and request_interceptor.rs: `set_request_gate` lets the embedder approve requests on the
network thread. Otherwise each one waits for the embedder's event loop: 13 ms in a Wooble window.
Also process-wide.

## HTTP cache

- http_cache.rs: the memory cache is limited to 24 MiB of bodies, upstream only counts entries.
  The excess, and everything on memory pressure, moves to the disk cache. Unfinished bodies stay.
- disk_cache.rs: evicts the oldest entries instead of the newest, cannot loop forever when its
  bookkeeping is off, and skips responses larger than a quarter of the cache.
- disk_cache.rs: temporary sessions (private tabs) have no disk cache. Upstream put it in
  `%TEMP%/cache.sqlite3`, shared by all such sessions.
- disk_cache.rs: an index on `size`. Upstream reads every row, bodies included, to sum the sizes on
  each store and load.
