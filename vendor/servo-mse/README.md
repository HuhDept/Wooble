# MediaSource support for Wooble on Windows

The Servo crates in `components` are based on the published Servo 0.9.0 crates. They combine the GStreamer-backed DOM and player changes from [Ashwin Naren's MediaSource branch](https://github.com/arihant2math/servo/commit/342fc39289fa1fd96fa04663ea4ebde797bad415) with the object URL storage approach from [Servo PR #47269](https://github.com/servo/servo/pull/47269). The patched sources retain their MPL headers.

The GStreamer patch targets gst-plugins-bad 1.28.10. It releases the MSE source lock when some tracks have yet to receive initialization data and shuts down pad tasks before removing tracks. The Windows packaging script compiles the patched LGPL library from source and places the resulting DLL beside the executable.

The Servo patch also reports buffered ranges from the active tracks and keeps an already-playing media element playing when its metadata is refreshed. PlayBin's network buffering is disabled for MSE sources because the page supplies the media segments.

Two further changes are not related to media. `WebViewBuilder::scripting_enabled` and `WebView::set_scripting_enabled` turn page scripts off, inline ones included; the flag is kept in a process-wide table in `components/script/lib.rs`, so it works only while Servo runs in a single process. `servo::reg_suffix` is re-exported so that Wooble can compare registrable domains.

Build and package from a Visual Studio developer shell with `scripts/package.ps1`. Refer to `docs/WINDOWS.md` for SDK requirements and the playback check.
