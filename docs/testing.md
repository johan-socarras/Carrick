# Testing

How Carrick is tested, and what has been tried beyond the automated tests.

## Automated tests

```
cargo test
```

runs everything that needs neither the Internet nor a graphics adapter, on
Windows and Linux. The CI runs it on Ubuntu on every push, and on Windows by
hand.

- **The core** (`crates/carrick-core/tests/transfer.rs`): real transfers
  between endpoints in one process, with no relay and no Internet. A folder
  arrives identical; a stopped transfer leaves its finished files in place and continues
  from where it stopped; files that already exist are asked about, and are
  skipped or replaced as answered. A send waits its turn off the network,
  gives way to another and comes back while its receiver carries on; a send
  someone has in full ends when stopped; a transfer cannot run twice on one
  computer; the history keeps the last three; and, on Windows, a hidden
  `desktop.ini` arrives hidden.
- **The window** (`crates/carrick-gui/tests/window.rs`): the window is driven
  from code through its accessibility tree, with [egui_kittest], without being
  shown. Two windows in one process send a folder to each other through their
  buttons, and it arrives identical, with an empty file, an empty folder and
  a non-ASCII name: drop a folder, ask for a long code, *Start sending*, *Copy*
  and *Copy command*; paste, choose a folder, *Start receiving*. Stopped, the
  send ends and both sides find it under *Show history*. Other tests cover
  *Stop* and *Continue* of a send nobody has yet, a second send that waits in
  line and goes first, a receive run by a terminal on the same computer, the
  recent folders of *Save to*, a long name that must not push the buttons
  out, *Forget*, the question about existing files, the light and dark modes,
  and the links in About.

Two tests are ignored by default:

```
cargo test -p carrick-gui --test window -- --ignored
```

sends with a real four-word code over the Internet, through the public lookup
service.

```
CARRICK_SCREENS=<folder> cargo test -p carrick-gui --test screens -- --ignored
```

draws every screen to a PNG from real transfers between windows, in light and
dark. The screenshots in this repository come from it. It needs a graphics
adapter (wgpu takes a software one when there is one).

## Beyond the automated tests

- **Size and interruptions.** 100 GB between two processes on one Windows
  machine, with both sides killed and frozen half way: the files arrived
  identical. A release build moved 4 GiB at about 250 MiB/s, held to 8
  threads.
- **Windows and Linux together.** Transfers between Windows and Linux (Ubuntu
  26.04), in both directions.
- **A simulated network.** Two hosts, each behind its own NAT router, and a
  relay of our own, in Linux network namespaces. Carrick connects directly
  through ordinary routers, survives a 45-second network cut, keeps going when
  the receiver moves to another network, and falls back to the relay when both
  routers remap ports per destination. With those strict routers, one port
  opened on the sender's router (`--port`, `--public-addr`) made the transfer
  go directly, also with no relay at all and only a ticket copied across.
- **The relay container** (`relay/`) was built and run with Docker Compose,
  with its own certificate authority, and a transfer forced through it
  arrived identical.
- **The window on Linux** (X11, on a virtual display): two real windows sent
  a folder to each other, with files dropped from a GTK drag source, the
  ticket copied and pasted through the clipboard, and the destination chosen
  in the system dialog through the XDG portal.
- **A Linux desktop** (Ubuntu 26.04, GNOME on Wayland, the `.deb` installed
  with `install.sh`): while a transfer runs, `systemd-inhibit --list` shows
  Carrick blocking idle sleep, and the lock goes when it ends; the
  notification shows on screen, as Carrick; with `carrick autostart on` and a
  real reboot half way through 16 GiB, the desktop started `carrick resume`
  at sign-in, both sides carried on from where they were and the file
  arrived identical. The window under Wayland did not take dropped files
  (winit does not support it there), so it now opens through XWayland, where
  files dropped from the file manager are taken.
- **A real reboot on Windows**: with `carrick autostart on`, `carrick resume`
  started at sign-in and finished an 8 GiB transfer, identical.
- **The window's ways of drawing.** On Windows it opened on the graphics card,
  with OpenGL and with the software renderer; on Linux, with its graphics
  drivers taken away on purpose, it fell back from wgpu to OpenGL, and with
  none left it showed its message.
- **The installers.** On Windows the setup installs, works from a new terminal
  and from the Start menu, updates an older version in place, and uninstalls
  leaving the user's PATH as it was. `install.ps1`, run as `… | iex` in
  Windows PowerShell 5.1 and in PowerShell 7, downloads the release's
  installer, checks its SHA-256 and installs it; without access to the
  release it stops with a clear message and installs nothing. The `.deb` is built in an Ubuntu 24.04 container; it installs, runs and is removed on a fresh Ubuntu 24.04, and on Ubuntu 26.04 it installs with apt,
  its window opens, and it is removed cleanly.
- **Real use.** 191 GB in 208 files between two office computers, directly.

## Not tested yet

- A mobile carrier, and reaching a computer from outside through a port
  opened on its router (UPnP opened one on a real home router, but that
  router sat behind another NAT). NAT-PMP and PCP.
- The window under Wayland itself (it opens through XWayland), and macOS.
- The relay container's Let's Encrypt mode.

[egui_kittest]: https://github.com/emilk/egui/tree/main/crates/egui_kittest
