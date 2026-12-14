# Module Store and native modules

The Store accepts an HTTP or HTTPS repository URL in its search field. A Cloudflare
Worker, static web host, raw JSON URL, or local HTTP server can publish the same
format. A directory URL tries index.json, then manifest.json, then
modules/index.json when the earlier files return HTTP 404 or 410. Invalid
catalogs remain errors. A GitHub repository root uses its default branch;
GitHub tree URLs select a module directory, and blob URLs resolve to raw JSON.
For branch names containing slashes, use a raw JSON URL. Hosting
does not need a special API or CORS headers: WinMNG fetches repositories after
login. Repository URLs cannot contain embedded credentials.

A catalog contains a name and modules array. Each module contains id, name,
description, and a versions array. Each version contains version and url, for
example:

    {
      "name": "My modules",
      "modules": [{
        "id": "my_module",
        "name": "My module",
        "description": "A native module with its own controls",
        "versions": [
          {"version": "2.0.0", "url": "packages/my-module-2.zip"},
          {"version": "1.0.0", "url": "packages/my-module-1.json"}
        ]
      }]
    }

Optional sha256 checks exact downloaded bytes; use 64 hexadecimal characters.
package or manifest may replace url. Relative URLs resolve against the fetched
catalog URL, including redirects. A single release can put version and url
directly on its module entry. A top-level array of entries is also accepted. A
direct module manifest URL can be installed without a catalog. Semantic versions
sort newest first; custom labels sort lexically after semantic versions.
Repositories are limited to 2 MiB, 64 modules and 32 versions per module.

A directory with only manifest.json can be installed directly. JSON packages
also fetch their declared entry and GUI file (gui.html by default for an HTML
GUI), relative to the manifest URL. An optional files array lists other required
relative file paths, such as CSS or images. At most 64 distinct companion files
and 128 MiB including the manifest are allowed. Paths must stay inside the module
directory; missing files cancel installation without replacing an existing module.
The entry file receives executable permission on Unix. ZIP packages retain their
packaged modes and can include additional assets without a files list. A JSON
release sha256 checks the manifest bytes only; use a ZIP and its hash to verify
all package files together. Companion URLs percent-encode literal filenames.

This source tree publishes modules/index.json for QEMU only. Serve the repository
root, modules/, or modules/qemu/ over HTTP and paste that URL into the Store.
No example module is listed or automatically installed. The source catalog
version must be updated alongside the QEMU manifest when publishing a new version.

Installed modules appear in the drawer's dynamic section; each opens its own
workspace with the module name in the navbar and page title. HTML modules start
on their full-width Interface tab. Configuration, Files, Output and Update ZIP
remain available separately, and switching these views keeps the GUI loaded.
Modules without HTML start on their manifest fields and actions. **Add tabs**
opens the Store to download more modules. Built-in tabs stay separate; drag
dynamic tabs to reorder them. The Store offers install, update, uninstall, local
JSON/ZIP upload, and a version selector. Updates require the installed version
to still match the version shown in the Store. An accidental
downgrade or same-version replacement is refused. Explicitly allowing a downgrade
permits an older version while preserving data. Store installs record their
originating catalog in .store.json; another source cannot update that installed
version. Use the original repository or uninstall first to change sources.

A native module folder contains manifest.json, optional executable files, and
optional HTML/config files:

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

entry is relative to the module directory. Omit runtime for a compiled native
executable. A native launcher or sh can be selected through runtime; an array
supplies launcher arguments. args follows the entry path. On Unix, .sh entries
use sh; Windows .cmd/.bat entries use cmd.exe. Inline HTML is supported through
html or gui.html. Each manifest defines its own actions; the client does not
impose generic start/stop buttons. Binary downloads support $os, $arch and $exe
expansion. Existing Python modules need a native port.

ZIP packages put the manifest at the root or inside one top-level folder. JSON
packages contain a standalone manifest with inline GUI/actions. Downloads are
limited to 128 MiB, extracted ZIP content to 1 GiB and 10,000 entries, and manifests
to 1 MiB. Packages are staged and validated before atomic replacement. Module IDs
and selected versions must match the package manifest. Updates preserve
module_config.json, the entire data/ tree and other existing files not replaced
by the package; a running module must stop before update. Failed updates leave
the installed module intact. Paths cannot escape the module directory, ZIP links
are rejected, and native executables retain ordinary Unix modes. User modules are
never removed to clean source examples.

No example module or manifest is embedded, generated, or automatically installed
by the binary. Maintained module source packages remain here for publishing
separately. The QEMU package is documented in qemu/README.md.

Module stdout/stderr is captured with an 80 KB / 300-line limit. File transfers
stream through temporary files. The web text editor accepts files up to 8 MiB;
larger files can be uploaded/downloaded. Modules share the server user's OS
permissions; API path confinement is not an OS sandbox. Install trusted packages.

For a local repository check, put an index.json and referenced packages, or a
manifest.json and its companion files, in a temporary directory and run
python3 -m http.server 8000 --bind 127.0.0.1 there.
Enter http://127.0.0.1:8000/ in the Store. The integration command
node tests/modules_store_smoke.cjs ./target/release/winmng creates this fixture
without writing user data.
