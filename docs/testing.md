# Testing

How Carrick is tested, and what has been tried beyond the automated tests.

## Automated tests

```
cargo test
```

runs everything that needs neither the Internet nor a graphics adapter, on
Windows and Linux. The CI runs it, with clippy, on Ubuntu and on Windows on
every push.

- **The core** (`crates/carrick-core/tests/transfer.rs`): real transfers
  between endpoints in one process, with no relay and no Internet. A folder
  arrives identical; a stopped transfer leaves its finished files in place and continues
  from where it stopped; files that already exist are asked about, and are
  skipped or replaced as answered. A send waits its turn off the network,
  gives way to another and comes back while its receiver carries on; a send
  someone has in full ends when stopped; a transfer cannot run twice on one
  computer; the history keeps the last 100, with the other computer's name;
and, on Windows, a hidden
  `desktop.ini` arrives hidden. A send grows: files added while a receiver
  is half way arrive too, without it starting again; someone who already had
  everything gets only the new ones with the code again; a paused send takes
  more and is offered with them when resumed; and something already in the
  send is refused.
  A send that asks first gives nothing before the yes, neither to a receiver
  nor to an altered one that asks for data anyway; the answers hold after a
  restart, when nobody new gets in. The lock counts wrong passwords across data
  folders and at once, and a missing or damaged file does not open it.
  A send that expires lets nobody new in, and whoever had started finishes,
  after the first copy and at its moment, also after a restart; one nobody
  came for ends by itself; and the chosen port is used again after a restart.
- **The window** (`crates/carrick-gui/tests/window.rs`): the window is driven
  from code through its accessibility tree, with [egui_kittest], without being
  shown. Two windows in one process send a folder to each other through their
  buttons, and it arrives identical, with an empty file, an empty folder and
  a non-ASCII name: drop a folder, *Start sending*, *Copy code* and *Copy
  terminal command*; type them, choose a folder, *Start receiving*: with no
  Internet, the receiving window finds the sender by asking the network. Stopped, the
  send ends and both sides find it under *History*, with *Show files*. Other
  tests cover *Stop* and *Continue* of a send nobody has yet, a second send
  that waits in line and goes first, a receive run by a terminal on the same
  computer, the recent folders of *Save to*, a long name that must not push
  the buttons out, *Forget*, the question about existing files, the light and
  dark modes, the tabs of Settings and its links in About, History entries
  kept by 0.4.0, and *+ Add files…* on a send's card, through Carrick's
  browser while it is offered and again while it is paused, after which
  another window receives everything with the same code.
- **Styles and languages** (`crates/carrick-gui/tests/style_and_language.rs`,
  apart because both are the program's own, not one window's): Terminal and
  Spanish are chosen, change the window at once and are kept. A test in
  `src/i18n.rs` reads every text the code shows and fails if a language lacks
  one, has one the code no longer uses, or fills in something the English
  does not.

The copy for the Microsoft Store has the same tests, without those of updates:

```
cargo test -p carrick-core -p carrick -p carrick-gui --features carrick/store,carrick-gui/store
```

A few tests are ignored by default:

```
cargo test -p carrick-gui --test window -- --ignored
```

sends with a real four-word code over the Internet, through the public lookup
service.

```
CARRICK_OLD=<carrick 0.8.1> cargo test -p carrick --test old -- --ignored
```

sends to an older Carrick, which is let in, or refused, only when answered.

The tests of the window and of the core use locks of their own; the ones that
start the `carrick` program fail for whoever has their own lock on.

```
CARRICK_SCREENS=<folder> cargo test -p carrick-gui --test screens -- --ignored --test-threads=1
```

draws every screen to a PNG from real transfers between windows, in light and
dark, and the main screens in the Terminal style and in other languages
(one at a time: the style and the language are the program's own).
`CARRICK_SCREENS_STYLE=terminal` draws them all in the Terminal style. The screenshots in this repository come from it. It needs a graphics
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
- **A network with two Internet lines**, in the same simulated network: the
  receiver's router goes out by one address to the relay and by another to
  the sender. Asking only the relay, the copy went through it; asking a
  second server too, it went directly from the start, and so it did the next
  time from memory alone, with only the relay to ask.
- **The Windows installer and the firewall.** `packaging/windows/firewall.ps1`
  was run against a made-up folder: with a blocking rule like the one Windows
  writes when its question is cancelled, it took that rule away, kept the one
  Windows wrote to allow Carrick, added its own two (inbound, UDP, any network)
  once however many times it ran, and took only its own away on uninstall. The
  installer then asked once for administrator rights on a Windows 11 machine,
  added the rules, and asked nothing when installed again.
- **Public networks turned off.** What `firewall.ps1` does with the rules was
  tried against made-up rules in place of the system's: turning it off, an
  update after that, a new block by Windows, turning it on again and
  uninstalling. Without an administrator, Windows refuses the change.
- **UPnP off.** On Linux, in a network of two with nothing else on it, every
  packet to the router was looked at for 25 s: with UPnP on, it was asked for;
  with it off, by the option, the variable or the choice in Settings, there was
  nothing for UPnP, NAT-PMP or PCP. NAT-PMP and PCP were not seen with it on
  either, so for those two the off side alone was seen.
- **Expiring, with 0.8.1 at the other side.** On one Windows computer, 0.8.1
  received from a send that ends with the first copy; coming late to an expired
  one, it was told so; and with a fixed port and no UPnP, a file sent by 0.8.1
  arrived identical.
- **The lock and the question, in a terminal.** On Linux, with a real
  terminal's stand-in: the lock was not avoided with `CARRICK_HOME`, with `HOME`,
  from another terminal, with nobody there or with its file gone; after five
  wrong passwords every terminal had to wait; `carrick resume` went on without
  asking; the reset was refused without root, also to a user posing as root,
  and left nothing owned by root. A receive waited for the *y*, and an *n* ended
  it.
- **Relay reports.** With direct paths turned off on Windows, and with UDP
  blocked on Linux, a copy through the public relay left a report on both
  sides, with neither the code nor the file's name in it. When UDP was let
  out again half way, the copy moved to a direct path by itself and the report
  said when.
- **A wrong date.** On Linux, with a made-up date for Carrick alone and the
  search on the same network cut off: 8 days and a year behind, the receiver
  never found the sender, and Carrick said why; with `--ignore-date`, or once
  the date was put right half way, the file arrived. A year ahead, it arrived
  with `--ignore-date`. Five days behind needs nothing. Not tried yet on a
  Windows computer with its clock changed.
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
- An office network with two real Internet lines, with this version: only the
  simulated one was tried, with earlier versions.
- Windows Hello and the credentials window of Windows, for real: the tests
  answer in their place.
- The switch for public networks against the real Windows Firewall, with its
  administrator's question, and copies on a network marked as public.
- The package for the Microsoft Store, installed: it is built, and its programs
  pass the tests, but its startup task, notifications, `carrick` command, data
  folder and firewall rule have not been seen working, nor has it been through
  the Windows App Certification Kit.
- A send that expires left running for its whole hour or day; the tests bring
  its moment forward.
- Saying no to the installer's administrator question, and a firewall rule set
  by group policy (the installer cannot take that one away).

[egui_kittest]: https://github.com/emilk/egui/tree/main/crates/egui_kittest
