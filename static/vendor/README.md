# Embedded browser dependencies

These files keep the existing client usable without reaching a public CDN.
`src/assets.rs` embeds the runtime assets and their licenses into the binary.
The source versions match the URLs used by the client before vendoring:

| Dependency | Version | Source | License |
| --- | --- | --- | --- |
| Font Awesome Free | 6.4.0 | cdnjs, `font-awesome/6.4.0` | MIT code, SIL OFL fonts, CC BY icons; see `licenses/fontawesome-LICENSE.txt` |
| Chart.js | 4.4.8 | jsDelivr, `chart.js@4.4.8` | MIT; see `licenses/chartjs-LICENSE.md` |
| xterm.js | 5.3.0 | jsDelivr, `xterm@5.3.0` | MIT; see `licenses/xterm-LICENSE.txt` |
| xterm-addon-fit | 0.8.0 | jsDelivr, `xterm-addon-fit@0.8.0` | MIT; see `licenses/xterm-addon-fit-LICENSE.txt` |
| Ace | 1.32.7 | cdnjs, `ace/1.32.7` | BSD; see `licenses/ace-LICENSE.txt` |
| Tabler | 1.8.4 | jsDelivr, `@tabler/core@1.8.4` | MIT; see `licenses/tabler-LICENSE.md` |

Font Awesome CSS uses local `webfonts/` paths and WOFF2 fonts. The original
TTF fallbacks are omitted to keep the binary small. JavaScript source map URL
comments are removed because development source maps are not distributed.
The library code and its license notices are otherwise retained.

Ace loads its existing dark theme and common syntax modes from the same local
directory. The client disables background workers and falls back to plain text
for modes outside the bundled set. Search, prompt and settings extensions used
by the editor's default commands are available locally as well.

`UPSTREAM_SHA256.json` records the downloaded upstream files before these path
and source map changes. Update the version, source record, licenses, embedded
asset allowlist and offline asset tests together when changing a dependency.
