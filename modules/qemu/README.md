# QEMU module

This optional module runs QEMU on the WinMNG server and presents its VNC display
in a browser tab. It is published separately: WinMNG does not embed, generate or
install this package automatically. QEMU executables, guest images and firmware
are not included. Install the QEMU system packages you need and make their
executables available in the server process's PATH.

Create a repository in a new output directory using Node.js, without extra
packages:

```sh
node modules/qemu/package.cjs /tmp/winmng-qemu-repository
python3 -m http.server 8000 --bind 127.0.0.1 --directory /tmp/winmng-qemu-repository
```

The output directory must not exist; its parent must exist. The command writes
`qemu-<version>.zip` and `index.json`, with the manifest version and SHA-256 of
the exact archive. The ZIP contains only the maintained `manifest.json` and
`gui.html`; configuration, disks, installed module files and other data are
excluded. For the same source bytes, archive bytes are reproducible. Host both
output files on an HTTP(S) static site or Worker. In **Module Store**, enter the
repository URL (locally `http://127.0.0.1:8000/`) and choose **Install**. Local
ZIP upload in the Store also accepts the generated archive.

You can also serve this source directory directly over HTTP(S) and paste its URL
into the Store. When index.json is absent, WinMNG discovers manifest.json and
downloads gui.html alongside it. The repository root and modules/ are supported
through the maintained modules/index.json catalog. Use the ZIP publisher above
when the catalog hash must cover both manifest and GUI bytes.

For a new release, change the source manifest version before publishing into a
new directory. To offer several versions, keep the older ZIPs on the same host
and merge their version entries into the published catalog. Preserve each ZIP's
recorded hash. Store updates must come from the original repository, require the
expected installed version, and preserve module configuration and `data/`. Stop
the VM before an update or removal.

Open the installed QEMU tab and choose **Detect / refresh**. Discovery checks
`qemu-system-x86_64`, `qemu-system-aarch64`, `qemu-system-ppc` and
`qemu-system-ppc64`, and reads each available executable's CPU, machine and
accelerator lists. CPU and machine fields accept names reported by that QEMU
build. `host` is first and the default CPU choice. With software emulation it
maps to `max` (PowerPC uses `G4` or `power8`). Auto acceleration uses accessible
KVM for native Linux guests, HVF on macOS, WHPX on Windows, or TCG software
emulation; explicitly selecting another accelerator requires host/QEMU support.

The module's **Configuration** tab also exposes every VM setting and the
manifest actions. It remains usable if the optional HTML interface is missing;
update the installed module from the Store or its ZIP to restore `gui.html`.
Version 1.0.1 adds this configuration schema and can update a 1.0.0 installation
without changing its saved settings or disks. It also connects the display
through "/ws/modules/qemu", which uses the authenticated relay tunnel when
accessing a manager through a relay. Update both manager and relay binaries
when using this version through a relay.

Configure RAM, core count, machine, CPU features, disk image and format/cache,
ISO, kernel/initrd and kernel arguments as needed. File paths are native to the
server; relative paths resolve inside the installed module directory. Browse
uses WinMNG's file picker. Disk images must already exist; this GUI does not
create them. Network uses QEMU user networking. USB adds an xHCI controller and
tablet; Virtio selects disk and network devices. Device, firmware and accelerator
availability depend on the selected guest architecture and installed QEMU build.
Errors appear in the module's **Output**.

Choose **Run**, then click the display or **Connect display**. WinMNG chooses an
available loopback VNC port and retries startup with another port if needed.
The browser connects through the authenticated WinMNG WebSocket; at most two
viewers can connect to each VM. **Focus / full screen** enlarges the viewer.
Pointer buttons, wheel, desktop keys and the small mobile key bar send guest
input. The mobile text field sends ASCII keys; committed Vietnamese characters
are converted to their unaccented Latin letters. The guest receives no Unicode
text or clipboard synchronization. On-screen key taps release the active
modifier buttons after that key.

**Audio on host** plays on the server where QEMU runs; the VNC browser viewer
does not stream audio. VirGL needs an EGL-capable QEMU build and an accessible
render GPU. Choose a compatible guest driver for Virtio/VGA. Hardware
acceleration, VirGL, guest audio and every device combination require testing
on the intended host. This module provides the VNC viewer rather than a SPICE
viewer.

Shut the guest down from its operating system before **Power off** to protect
disk data. Power off and module removal terminate the QEMU process and close
its viewers. A running VM cannot be started again with different settings;
stop it first. QEMU runs with the WinMNG server user's permissions.

The real runtime checks use disposable images and data roots:

```sh
node tests/qemu_smoke.cjs ./target/release/winmng
node tests/qemu_browser_smoke.cjs ./target/release/winmng
node tests/qemu_browser_smoke.cjs ./target/release/winmng --relay
```

These commands need local QEMU (and Chromium for the browser check). Startup
of a guest architecture under TCG does not verify a native manager build for
that architecture, hardware acceleration, or browser audio.
