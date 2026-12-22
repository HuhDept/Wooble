# Third-party software

Wooble itself and the patched Servo crates in `vendor/` are under the MPL-2.0. Their source is in <https://github.com/HuhDept/Wooble>.

The release archive also contains, in its `third-party` folder:

- `rust-crates.txt`: every Rust crate in the build with its license text.
- `runtime-packages.json`: the media libraries with versions, licenses and download addresses. Their license texts are in the folders beside it.

GStreamer, GLib, FFmpeg and several smaller libraries are under the LGPL. Wooble loads them as separate DLLs, which you can replace with your own builds. FFmpeg is built without its GPL parts (x264 and x265). Source code:

- FFmpeg 9.1.0: <https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz>
- GStreamer 1.28.10: <https://gstreamer.freedesktop.org/src/>. The changed MediaSource library is built from the archive, patch and script in `third-party`.
- Everything else: the conda-forge recipes, <https://github.com/conda-forge>, name the source of each package.

FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project.
