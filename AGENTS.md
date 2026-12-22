# Wooble: guide for AI agents

Native Windows browser in Rust on a patched Servo, UI in egui, customised by its own language (`.wbl`).
Repository: `HuhDept/Wooble`.

## Build and test

GStreamer is not installed system-wide. Set this in the shell first (PowerShell, from the repo root):

```powershell
$sdk = "$PWD\target\gstreamer\Library"; $env:WOOBLE_GSTREAMER_SDK = $sdk; $env:PKG_CONFIG_PATH = "$sdk\lib\pkgconfig"; $env:Path = "$sdk\bin;$env:Path"
```

```powershell
cargo test --workspace --lib --bins --no-fail-fast
```

- `target/` is not in git. On this layout the SDK lives in `target/gstreamer`, so never run `cargo clean`;
  on a fresh clone point `$sdk` at your own GStreamer 1.28.10 MSVC install.
- Known flaky: one of the `tests::servo_*` tests in `src/main.rs` can fail with `Already initialized`
  (Servo options are process-wide and tests share a process). Run that test alone to check it.
- `tests::servo_opens_auxiliary_views_in_the_openers_workspace` starts the private worker, so it needs a current
  `target/debug/wooble.exe`: run `cargo build` first.
- `.cargo/config.toml` enlarges the stack of Servo's style threads: without it debug builds overflow on github.com.
- Doc-tests cannot run here (`rustdoc` is missing from the toolchain), hence `--lib --bins`.
- Warnings from `vendor/` are expected.
- `build.rs` needs `rc.exe` for release builds (Visual Studio Developer prompt).
- Packaging: `scripts/package.ps1` (see `docs/WINDOWS.md`). It swaps the GPL FFmpeg of the SDK for an LGPL build and
  fails when a GPL library is left.

## Where things are

Dependencies point downwards: `wooble` (src) -> `ui` -> `core` -> `engine`, `storage`; `ui` also uses `lang`;
everything shares `types` (`storage` uses no other Wooble crate).

| Path | What |
| --- | --- |
| `src/main.rs` | CLI flags, window startup, integration tests |
| `src/single_instance.rs` | Named pipe: a second launch forwards its URL |
| `crates/wooble-types` | Shared types and traits (`Action`, `ScriptEngine`, theme, policy) |
| `crates/wooble-lang` | `.wbl`: `lexer` -> `parser` -> `ast` -> `compiler` -> `vm`; `modules` (imports, blocklists) |
| `crates/wooble-storage` | SQLite profile, bookmarks, Chromium import |
| `crates/wooble-core` | `BrowserCore` state: tabs, workspaces, hibernation, downloads, filters |
| `crates/wooble-engine` | `WebEngineBackend` trait + `StubEngine` (`lib.rs`), Servo backend, private worker |
| `crates/wooble-ui` | egui shell, one file per surface |
| `vendor/` | Patched Servo crates (see `[patch.crates-io]`; local changes to `servo-net` are listed in its `WOOBLE.md`); do not reformat or "tidy" |
| `wooble.wbl` | Default user config |

### `wooble-core/src`

- `lib.rs`: the `BrowserCore` struct, its constructor and public re-exports.
- `browser/`: `impl BrowserCore`, split into `tabs`, `memory`, `navigation`, `page_settings`,
  `workspaces`, `actions`, `events`, `filtering`.
- `address.rs` (URL input), `tab_views.rs` (create/wake engine views), `session.rs` (persistence).

### `wooble-engine/src`

- `servo_backend.rs`: structs and state. In `servo_backend/`: `backend` (trait impl), `lifecycle`
  (start Servo, spawn/destroy views), `delegate` (Servo callbacks), `request_gate` (request rules on
  network threads), `user_content`, `convert`.
- `private_ipc.rs`: private tabs run in a `--private-engine` child process. In `private_ipc/`:
  `proxy` (parent), `worker` (child), `wire` (protocol), `win_shm` (frames).
- `*.js`: scripts injected into pages.

## Common changes

- **New engine operation:** trait in `wooble-engine/src/lib.rs` -> `servo_backend/backend.rs` ->
  for private tabs also `private_ipc/{wire,proxy,worker}.rs` -> caller in `wooble-core/src/browser/`.
- **New browser behaviour:** method in the matching `browser/*.rs`; UI only calls `BrowserCore`.
- **New `.wbl` feature:** `wooble-lang` (lexer to vm) -> `Action` in `wooble-types` ->
  `browser/actions.rs`; document it in `docs/WOOBLE-LANG.md`.

## Conventions

- Comments and identifiers are English; `ROADMAP.md` and `docs/` are Russian.
- Interface text is in Russian and English: `tr("…", "…")`, or `tr!("… {x}", "… {x}")` instead of `format!`, from
  `wooble-types/src/language.rs`. The Windows display language picks one. `WOOBLE_LANG=ru` or `en` overrides it;
  tests must pass with both.
- `wooble-core` tests use `StubEngine`, so core logic is testable without Servo.
