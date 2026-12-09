# Native modules

A module folder contains `manifest.json`, an entry file, and optional HTML/config
files. The Rust server reads the existing manifest, GUI, and configuration format.

```json
{
  "id": "my_module",
  "name": "My module",
  "version": "1.0.0",
  "entry": "my-module",
  "runtime": "native",
  "args": ["--verbose"],
  "gui": {"kind": "html", "file": "gui.html", "embed_shell": false},
  "ui": {"fields": [], "actions": []}
}
```

`entry` is relative to the module directory. Omit `runtime` for a compiled native
executable. A native launcher or `sh` can be selected explicitly through `runtime`;
an array supplies launcher arguments. `args` follows the entry path. On Unix,
`.sh` entries use `sh`; Windows `.cmd`/`.bat` entries use `cmd.exe`. The server and
bundled demo run entirely in Rust. Existing Python modules must be ported to a
native executable before running with this version.

Import a ZIP with the manifest at its root or inside one top-level folder. Imports
are staged and validated before replacing an installed module. Relative file
paths and ZIP entries cannot escape the module folder. ZIP symbolic links are
rejected. Native executables retain ordinary Unix permission bits from the ZIP.

The bundled `demo_inline_gui/main.rs` is compiled into `winmng`. Its manifest uses
`"runtime": "builtin:demo_inline_gui"`, so it runs without `rustc` on the target
machine. It reads the same `module_config.json` values (`message` and `repeat`) and
prints a batch every four seconds. Its original `gui.html` is preserved byte for
byte. The GUI's pre-existing example button still runs `python --version` as a
user command; that example needs Python installed if clicked.

Module stdout/stderr is captured with an 80 KB / 300-line limit. File transfers
stream through temporary disk files. The web text editor accepts files up to
8 MiB; larger files can be uploaded and downloaded. Native modules share the
server user's OS permissions; filesystem API confinement is not an OS sandbox.
