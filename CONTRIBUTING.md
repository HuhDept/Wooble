# Contributing

Issues and pull requests are welcome in English or Russian.

- The code map and test commands are in [AGENTS.md](AGENTS.md), the Windows build is described in [docs/WINDOWS.md](docs/WINDOWS.md).
- Most crates build and test without Servo and GStreamer. This is also what CI runs:

  ```powershell
  cargo test --locked --lib -p wooble-types -p wooble-lang -p wooble-storage -p wooble-core -p wooble-ui
  ```

- Add a test for new logic. Comments and identifiers are in English, the interface is in Russian and English (see `tr` in [AGENTS.md](AGENTS.md)).
- Do not reformat `vendor/`: it holds patched Servo crates, and every changed line makes the next upgrade harder. Describe changes there in the `WOOBLE.md` or `README.md` beside them.
- For bugs, give the Wooble version, the Windows version and the address of the page. After a crash, attach `%LOCALAPPDATA%\Wooble\crash.log`, but check it for private data first.

Contributions are accepted under the [MPL-2.0](LICENSE).
