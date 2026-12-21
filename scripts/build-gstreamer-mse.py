from pathlib import Path
import subprocess
import sys
import os

target = Path("target").resolve()
sdk = Path(sys.argv[1]).resolve(strict=True)
libs = target / "gst-plugins-bad-1.28.10" / "gst-libs"
source = libs / "gst" / "mse"
build = target / "mse-native"
build.mkdir(exist_ok=True)
generator = sdk / "bin" / "glib-mkenums"
for private in (False, True):
    stem = "mse-enumtypes-private" if private else "mse-enumtypes"
    headers = sorted(h.name for h in source.glob("*.h") if ("-private" in h.stem) == private and not h.name.startswith("mse"))
    for extension, template in {
        "h": """/*** BEGIN file-header ***/
#pragma once
#include <gst/mse/mse-prelude.h>
/*** END file-header ***/
/*** BEGIN enumeration-production ***/
DECORATOR GType @enum_name@_get_type (void);
#define @ENUMPREFIX@_TYPE_@ENUMSHORT@ (@enum_name@_get_type())
/*** END enumeration-production ***/
""",
        "c": """/*** BEGIN file-header ***/
#include <gst/mse/STEM.h>
/*** END file-header ***/
/*** BEGIN file-production ***/
#include "@filename@"
/*** END file-production ***/
/*** BEGIN value-header ***/
GType @enum_name@_get_type (void) {
  static gsize id = 0;
  if (g_once_init_enter (&id)) {
    static const G@Type@Value values[] = {
/*** END value-header ***/
/*** BEGIN value-production ***/
      { @VALUENAME@, "@VALUENAME@", "@valuenick@" },
/*** END value-production ***/
/*** BEGIN value-tail ***/
      { 0, NULL, NULL }
    };
    GType type = g_@type@_register_static ("@EnumName@", values);
    g_once_init_leave (&id, type);
  }
  return (GType) id;
}
/*** END value-tail ***/
""",
    }.items():
        template_file = build / f"{stem}.{extension}.template"
        template_file.write_text(template.replace("STEM", stem).replace("DECORATOR", "GST_MSE_PRIVATE" if private else "GST_MSE_API"))
        (source / f"{stem}.{extension}").write_bytes(subprocess.check_output(
            [sys.executable, str(generator), "--template", str(template_file), *headers], cwd=source
        ))

vswhere = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
installation = subprocess.check_output(
    [str(vswhere), "-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
     "-property", "installationPath"],
    text=True,
).strip()
if not installation:
    raise SystemExit("Visual Studio C++ x64 Build Tools are required")
vs = Path(installation) / "VC/Auxiliary/Build/vcvars64.bat"
includes = [libs, sdk / "include" / "gstreamer-1.0", sdk / "include" / "glib-2.0", sdk / "lib" / "glib-2.0" / "include", sdk / "include"]
args = ["cl", "/nologo", "/LD", "/MD", "/O2", "/std:c11", "/DBUILDING_GST_MSE", "/DGST_USE_UNSTABLE_API"]
args += [f'/I"{p}"' for p in includes]
args += [f'"{p}"' for p in sorted(source.glob("*.c"))]
args += ["/link", f'/LIBPATH:"{sdk / "lib"}"', f'/OUT:"{target / "gstmse-1.0-0.dll"}"']
args += [f"{lib}.lib" for lib in ("gstreamer-1.0", "gstbase-1.0", "gstapp-1.0", "gobject-2.0", "glib-2.0")]
cmdfile = build / "build.cmd"
cmdfile.write_text(f'@call "{vs}"\n@if errorlevel 1 exit /b %errorlevel%\n' + " ".join(args) + "\n")
subprocess.run(["cmd.exe", "/d", "/c", str(cmdfile)], cwd=build, check=True)
