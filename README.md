# Wooble

[Русская версия](README.ru.md)

A lightweight native Windows browser written in Rust. Pages are rendered by a patched [Servo](https://servo.org), the interface is [egui](https://github.com/emilk/egui), and everything is customised with one small language, `.wbl`, instead of extensions.

![Wooble start page](docs/screenshot.png)

> [!WARNING]
> Wooble is experimental. Servo runs in one process **without a sandbox**, so a hole in the engine exposes your whole Windows account. Do not use it for banking or other important accounts. Some sites do not work yet.

## Features

- Background tabs go to sleep and give their memory back; a RAM budget is set in the config.
- Tracker and ad blocking: a built-in list, plus EasyList, EasyPrivacy and Peter Lowe's list on demand.
- Private tabs in a separate process with a temporary profile.
- Workspaces, split view, command palette (`Ctrl+K`), reader mode (`Alt+R`), full-text history search.
- Import of bookmarks and history from Chrome, Edge, Brave and other Chromium browsers.
- Settings with ready-made themes, colors, your own workspaces, shortcuts, packs and memory limits (`Ctrl+E`), saved to the same file you can edit by hand. The theme can follow Windows.
- Hide any element of a page with a right-click, or write your own CSS for a site.
- Saved passwords, encrypted by Windows and filled in on your click.
- Themes, shortcuts, own commands and search engines, request rules and per-site zoom, CSS and JS in a [`wooble.wbl`](docs/WOOBLE-LANG.md) file that reloads on save.

The interface follows the Windows display language: Russian or English, and English for any other. Measurements against Chrome are in [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

## Limitations

- Windows 10 and 11, x64 only.
- No sandbox, extensions or sync.
- The builds are not signed, so SmartScreen may warn about them.

## Install

Download `WoobleApp-win-Setup.exe` from [Releases](https://github.com/HuhDept/Wooble/releases) and run it. An installed Wooble checks GitHub at start, downloads a new version and installs it after you close the browser. The zip archive does not update itself: unpack all of it and run `wooble.exe`. The profile is kept in `%LOCALAPPDATA%\Wooble`; with `--portable` it stays with the program.

## Build

You need Rust 1.99 or newer (MSVC), Visual Studio Build Tools, LLVM, Ninja, Python 3.11 or newer and the GStreamer 1.28.10 SDK. Details: [docs/WINDOWS.md](docs/WINDOWS.md) (in Russian). From a Visual Studio developer shell:

```powershell
.\scripts\package.ps1
```

This creates `dist/Wooble-v0.0.4-beta-win64.zip`. The first build takes long, because it compiles Servo.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities as described in [SECURITY.md](SECURITY.md).

## License

[MPL-2.0](LICENSE). The bundled media libraries have their own licenses, see [docs/THIRD-PARTY.md](docs/THIRD-PARTY.md).
