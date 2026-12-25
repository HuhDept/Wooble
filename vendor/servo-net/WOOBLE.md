# Local changes for Wooble

Source: servo-net 0.9.0 from crates.io (MPL-2.0), without the upstream integration tests.

Upstream writes cookies, HTTP auth and HSTS state only when Servo exits cleanly, so a crash loses
every login made since startup. The local change in resource_thread.rs also saves the public state
every 30 seconds when its SHA-256 hash changed, syncing a unique temporary file before renaming
with brief retries on sharing violations and cleaning up on failure. Shutdown wakes the saver
thread immediately via a condvar and always persists public state. A failed write is logged
instead of panicking. When upgrading Servo, drop this patch if upstream saves the jar while running.

lib.rs and http_loader.rs: `set_user_agent` gives one WebView its own User-Agent for all its requests.
The table is process-wide, so it works only while Servo runs in a single process.

lib.rs and request_interceptor.rs: `set_request_gate` lets the embedder approve requests on the
network thread. Otherwise each one waits for the embedder's event loop: 13 ms in a Wooble window.
Also process-wide.

## Connections that die

Upstream waits forever for a connection that went silent, and treats a file cut off in the middle as
complete: it runs half a script and caches it. YouTube then stayed empty until a restart.

- connector.rs: HTTP/2 connections are pinged every 15 seconds and closed after 10 more without an answer.
- http_loader.rs: a GET whose connection died before the answer (excluding connect, parse, and user
  errors) is sent once more. A body that broke off is requested again and continued only when
  `Content-Encoding` matches and either both carry the same strong `ETag` or neither has an `ETag`
  and `Last-Modified` (plus `Content-Length`, if present) match; retries stop immediately on fetch
  cancellation. Truncated HTTP/2, `Content-Length`, and `Transfer-Encoding: chunked` responses fail
  and are not cached. HTTP/1.1 connections have no ping and can still hang.
- http_cache.rs, http_loader.rs: requests waiting for that same body are woken with an error.
- lib.rs: `take_broken_document` reports a page whose HTML broke off (deduplicated per WebView),
  Wooble reloads it once.

## HTTP cache

- http_cache.rs: the memory cache is limited to 24 MiB of bodies, upstream only counts entries.
  The excess, and everything on memory pressure, moves to the disk cache guarded by a clear epoch
  so evicted entries cannot resurrect after `clear()`. Unfinished bodies stay.
- disk_cache.rs: evicts the oldest entries instead of the newest, cannot loop forever when its
  bookkeeping is off, skips responses larger than a quarter of the cache (removing any stale older
  entry for the same key), and leaves metadata untouched on SQLite write errors.
- disk_cache.rs: temporary sessions (private tabs) have no disk cache. Upstream put it in
  `%TEMP%/cache.sqlite3`, shared by all such sessions.
- disk_cache.rs: an index on `size`. Upstream reads every row, bodies included, to sum the sizes on
  each store and load.
