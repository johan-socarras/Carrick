<p align="center">
  <img src="packaging/carrick.png" width="96" alt="Carrick icon">
</p>

<h1 align="center">Carrick</h1>

<p align="center">
  Send files and folders from one computer to another, wherever they are:<br>
  directly, encrypted end to end, verified piece by piece, and carrying on by
  itself after a dropped connection. For Windows and Linux.
</p>

<p align="center">
  <a href="https://github.com/johan-socarras/Carrick/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/johan-socarras/Carrick/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/johan-socarras/Carrick/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/johan-socarras/Carrick"></a>
  <a href="#license"><img alt="License: MIT or Apache 2.0" src="https://img.shields.io/badge/license-MIT%20or%20Apache%202.0-blue"></a>
  <img alt="Runs on Windows and Linux" src="https://img.shields.io/badge/runs%20on-Windows%20%7C%20Linux-2bb3ff">
  <img alt="Written in Rust" src="https://img.shields.io/badge/written%20in-Rust-dea584">
</p>

![On the left, the sender shows the four-word code to give the other computer; on the right, a receiver is asked what to do with a file it already has](docs/screenshots/hero.png)

Moving 100 GB between two computers in different places usually means one of
two things. A cloud service, with its size limits and the wait to upload
everything before the other side can start downloading. Or a direct transfer
that someone has to watch, because a dropped connection, a laptop going to
sleep or a restart leaves it half done.

Carrick sends straight from one computer to the other, and the transfer does
not need anyone watching it. Both sides keep their state on disk: after a cut,
a closed window or a reboot, it picks up from the last verified piece. On the
other computer you only type four words.

Since 1.0.0 you also decide who gets in: approve each receiver, let a send
expire, lock Send and Receive with Windows Hello or a password, and choose the
port ([below](#protections)).

## Contents

[Download](#download) · [Features](#features) · [The window](#the-window) ·
[The terminal](#the-terminal) · [Getting through networks](#getting-through-networks) ·
[Updates](#updates) · [How it works](#how-it-works) · [Security](#security) ·
[Privacy](#privacy) ·
[Limits](#limits) · [Build from source](#build-from-source) ·
[Testing](#testing) · [Contributors](#contributors) · [Credits](#credits) ·
[License](#license)

## Download

The builds are in [Releases](https://github.com/johan-socarras/Carrick/releases).

- **Windows 11**: in PowerShell,

  ```powershell
  irm https://raw.githubusercontent.com/johan-socarras/Carrick/main/install.ps1 | iex
  ```

  downloads the installer of the latest release, checks it against the
  SHA-256 GitHub publishes for it, and runs it. Run it again to update.

  Or download `carrick-<version>-setup.exe` from the release yourself. It
  installs for the current user, without administrator rights, adds Carrick
  to the Start menu and `carrick` to the PATH, updates an older version in
  place, and uninstalls cleanly. It is not code-signed, so Windows
  SmartScreen warns the first time.

  It also asks once for administrator rights, to let Carrick through Windows
  Firewall: it takes away rules that block Carrick's two programs (Windows
  writes one when its own firewall question is cancelled) and lets them take
  UDP in on any kind of network. Without that, copies between computers on the
  same network can go through the relay, slowly. Carrick only talks to whoever
  has the code, so this lets no one else in. Saying no, or having no
  administrator rights, leaves Carrick installed as before; updates ask again
  only if the rules are gone, and uninstalling takes them away.

  From 0.3.0 on, Carrick tells you on Windows when there is a newer version and
  installs it when you choose ([below](#updates)).
- **Ubuntu 24.04 and newer**: in a terminal,

  ```bash
  curl -fsSL https://raw.githubusercontent.com/johan-socarras/Carrick/main/install.sh | bash
  ```

  downloads the `.deb` of the latest release, checks it against the SHA-256
  GitHub publishes for it, and installs it with apt (it asks for your
  password through sudo). Run it again to update.

  Or download `carrick_<version>-1_amd64.deb` from the release yourself and
  install it with

  ```bash
  sudo apt install ./carrick_*_amd64.deb
  ```

  It holds `carrick`, `carrick-gui`, a menu entry and the icon, and
  `sudo apt remove carrick` takes it away. Other distributions can build it
  from the source ([below](#build-from-source)).

## Features

- **You decide who receives** (since 1.0.0): ask before anyone gets anything,
  let a send expire, and lock the app with Windows Hello or a password
  ([below](#protections)).
- **Follows through.** The receiver reconnects without limit, notices a
  stalled connection, and asks only for what is missing. Kill either side half
  way and start it again: it continues from the last verified piece. While a
  transfer runs, the computer is kept awake; a system notification says when
  it ends.
- **Direct when possible.** Connections are peer to peer, with NAT traversal
  ([iroh]), and fall back to a relay only when no direct path exists. A
  receive gives the direct path up to 10 seconds to appear before the copy
  starts, and when the copy does go through a relay, both sides say why.
- **Encrypted end to end**, with QUIC and TLS 1.3. A relay forwards packets it
  cannot read.
- **Verified piece by piece.** Every 16 KiB is checked against the transfer's
  BLAKE3 root hash before it is written. A damaged piece is never saved.
- **Files appear as they arrive.** Each file goes to its folder as soon as it
  is complete and verified, so a stopped transfer keeps everything that had
  arrived whole.
- **Does not repeat itself.** Files the destination already holds, identical,
  do not travel. For files that differ, Carrick asks: replace them, skip them,
  or keep both.
- **Several receivers at once**, which also pass finished files to one
  another, so the sender does not have to upload everything to everyone.
- **A send can grow.** Forgot something? **+ Add files…** on the send's card
  adds files or folders to it while it is offered, or paused, under the same
  code. Whoever is copying gets them too without starting again, and whoever
  already has everything gets only the new ones by entering the code again.
  Only adding: nothing can be taken out of a send already offered.
- **Sends wait in line.** A second send waits for the first instead of
  sharing the connection with it, and **Send this first** lets an urgent one
  go ahead; the one it passes pauses and carries on by itself after.
- **No size, count or time limits.** Files are fingerprinted where they are,
  not copied first.
- **In nine languages**: English, Spanish, Portuguese, French, German,
  Italian, Russian, simplified Chinese and Japanese, in the system's language
  until you choose another.
- **Updates when you choose** on Windows: it tells you when there is a new
  version, installs only releases signed by the author, never in the middle of
  a transfer, and can go back to the version you had.

## The window

`carrick-gui` is one screen in two columns. On the left, **Send** and
**Receive**: drop files or a folder, or pick them with **Choose in PC…**, a
browser of its own that looks and works like the system's, File Explorer on
Windows and Files on Ubuntu, where files and folders are selected together
(the system's dialogs choose one or the other) and which can also make
folders, rename and move to the Recycle Bin; or type the four words and
choose a folder.
On the right, **Now** follows every transfer live, beside where it was
started, each with a tag saying what it does. A send shows its code in large
type, with **Copy code**, and under it the whole `carrick receive …` line for
a terminal on the other computer, with **Copy terminal command**; a receive shows the speed now and on average, the time left
and the time taken, and whether it goes directly or through a relay. Each
card has **Pause**, **Resume** and **Cancel**, and a send has
**+ Add files…**.

<p align="center">
  <img src="docs/screenshots/receive-progress.png" width="49%" alt="A transfer arriving: 157 MiB of 521 MiB, 30 percent, directly, computer to computer, with Pause and Cancel">
  <img src="docs/screenshots/transfers-sending.png" width="49%" alt="The sender's view: its code, and one receiver connected directly, 159 MiB of 521 MiB at 159 MiB/s">
</p>

A send started while another is on offer waits in line, and **Send this
first** lets it go ahead. Transfers that a terminal runs on the same computer
show up too, with their progress, instead of being offered to continue:

<p align="center">
  <img src="docs/screenshots/transfers-line.png" width="49%" alt="Two sends: one in line with Send this first, and one on offer, each with its code, Add files, Pause and Cancel">
  <img src="docs/screenshots/transfers-terminal.png" width="49%" alt="A receive running in a terminal on this computer: 3 GiB of 9 GiB, 40 minutes left, directly">
</p>

What was cut short, by a power cut or a restart, waits under **Interrupted**,
and Carrick says so when it opens, with **Resume all**. Closing the window
while something runs asks first: keep going in the background, with Carrick's
icon next to the clock, or pause and close. In **Settings**, under the gear, Carrick can start
with Windows (on from the first install) and resume what was interrupted by
itself:

<p align="center">
  <img src="docs/screenshots/choose-in-pc.png" width="49%" alt="Choose in PC: Carrick's own browser, with a folder and a file ticked together">
  <img src="docs/screenshots/close-question.png" width="49%" alt="Closing with two sends on offer: keep offering, stop offering and close, or do not close">
</p>

**History** shows the last transfers that ended, three unless Settings says
otherwise (up to 100), across the width of the window: when each started and
ended, to the second; how long it took; the average and the fastest speed; the
size and what travelled; the other computer's name; the route and its IP
address; and how many
times the connection dropped. **Show files** opens its folder. On the Receive side, **Save
to** opens with the folder used last time, and its arrow offers the last five:

<p align="center">
  <img src="docs/screenshots/transfers-history.png" width="49%" alt="The history: a send of 6 files and 521 MiB that took 17 seconds at 61.3 MiB/s on average, directly, and that 2 receivers got in full">
  <img src="docs/screenshots/receive-recent.png" width="49%" alt="Save to with its list of recent folders open, each with a cross to take it off the list">
</p>

It is light, dark, or as the system is, under Appearance in Settings, and
remembers the choice:

![The Send screen with its code, in light and in dark](docs/screenshots/light-and-dark.png)

Since 0.4.2 it comes in two styles, under Style in Settings: **Classic**, as
above, and **Terminal**, which looks like a program in a terminal, with
monospaced letters, thin square borders, bars of blocks and buttons like
`[ start sending ]`. Light and dark work with both:

![The Terminal style: a send through Carrick in light, and a code on offer in dark](docs/screenshots/terminal.png)

### Protections

Under Settings, **Security** and **Network** hold a few protections. Out of the
box they are all as if they were not there:

- **Lock Send and Receive**: asks for Windows Hello or a password (only a
  password on Linux) before sending, receiving, adding files to a send,
  changing the Security tab or going back to an earlier version. The window can
  stay unlocked for 5 or 15 minutes, or until it closes; the terminal always
  asks. What already runs, and what is resumed, goes on. There is one lock per
  user, for every copy of Carrick. A forgotten password is set again by proving
  who you are: to Windows, or on Linux with `sudo carrick lock reset`. **It
  stops whoever sits down at the computer, not someone who knows it well**
  ([Security](docs/security.md#the-lock)).
- **Ask me before anyone receives**: whoever enters the code gets nothing, not
  even the list of files, until you say yes. The answer holds for that receive,
  also after a restart. Receivers then do not pass pieces to one another, so
  with many of them it is slower.
- **The send expires**: never, after 1 hour, after 24 hours or after the first
  copy. Then nobody new can receive it; whoever had started finishes, also
  after a cut or a restart, for up to a day.
- **Port (UDP)**: a random one for each transfer, or always the one you choose
  (1024 to 65535). If it is in use, the transfer's card says so and which one
  is used instead.
- **Ask the router to open the port (UPnP)**: turned off, nothing is asked of
  the router, by UPnP, NAT-PMP or PCP. On some networks copies then go through
  the relay.
- **Accept connections on public networks** (Windows, installed copies):
  turned off, Windows Firewall lets Carrick take connections in only on
  private and domain networks. Changing it asks for an administrator, and an
  update leaves it as it was.

The terminal goes by them too, unless an option says otherwise.

<p align="center">
  <img src="docs/screenshots/settings-security.png" width="49%" alt="Settings, Security: the lock turned on with a password, asking before anyone receives, and when a send expires">
  <img src="docs/screenshots/settings-network.png" width="49%" alt="Settings, Network: the UDP port, asking the router to open it, and public networks">
</p>
<p align="center">
  <img src="docs/screenshots/approve.png" width="49%" alt="The question before anyone receives: a computer entered the code, with Refuse and Allow">
  <img src="docs/screenshots/unlock.png" width="49%" alt="Carrick asking for its password before going on">
</p>

It speaks nine languages, each shown in its own words under **Language** in
Settings, so anyone can find theirs whatever the window is in. Until one is
chosen it follows the system. Chinese and Japanese use the font the system
has (Microsoft YaHei and Yu Gothic on Windows, Noto CJK on Linux) and are
offered only where it is there. English is the original; the other languages
are new, written with the help of an AI, and corrections are welcome: open an
issue with the wrong words and better ones.

<p align="center">
  <img src="docs/screenshots/languages.png" width="70%" alt="Settings in Spanish: Appearance, Style, and the nine languages, each written in its own words">
</p>

The window draws on the graphics card. If that fails, even with a driver that
crashes, it starts again with OpenGL, then with the software renderer every
Windows has, and if nothing works it says so in a message instead of closing
without a word. It notes how it draws in `carrick-gui.log`, in its data
folder. On a Linux Wayland desktop it opens through XWayland, because under
Wayland it could not take dropped files; `CARRICK_WAYLAND=1` keeps it on
Wayland.

## The terminal

`carrick` does the same transfers as the window, on the same core.

```
$ carrick send ./photos
Ready to send photos — 1203 file(s), 98.4 GiB

On the other computer run:

    carrick receive dumpster-wikipedia-powwow-spectator
```

```
$ carrick receive dumpster-wikipedia-powwow-spectator
Connected directly, computer to computer
Receiving photos — 1203 file(s), 98.4 GiB
Receiving [======>         ] 41.2 GiB/98.4 GiB 112 MiB/s eta 8m
```

```
carrick send <PATH>...           offer files or folders, print the code
carrick receive <CODE> [-o DIR]  receive into DIR (default: current folder)
carrick resume                   continue everything unfinished on this computer
carrick list                     show known transfers, and which are running
carrick add <ID> <PATH>...       add to a stopped send; `resume` offers it with them
carrick cancel <ID>              forget a transfer
carrick autostart on|off|status  run `resume` at sign-in, to survive a reboot
carrick update [check|on|off]    install a newer version now, only look, or
                                 turn updating by itself on or off
carrick lock on|off|status|reset ask for a password before sending or receiving
carrick reports on|off|status    keep a report of why a copy goes through a relay
```

| Option | What it does |
|---|---|
| `send --ticket` | Give a long ticket instead of a code. A ticket carries addresses and needs no lookup at all, for a sender reached from outside through a forwarded port. On one network, with or without the Internet, a code is enough. |
| `send --receivers N` | Stop once N receivers have everything. By default the transfer stays on offer until you stop it. |
| `send --anonymous` | Do not say who sends: the other computer's History shows *Anonymous*, with no name or IP address. The copy still goes directly when it can, so the address is not hidden from the network. Not with `--ticket`, which carries addresses. |
| `send --expires WHEN` | When it stops being offered by itself: `never`, `1h`, `24h` or `first-copy`. A copy that had started finishes. By default, what the window's Settings say, or never. |
| `send --approve` | Ask before anyone receives, as in the window's Settings. With nobody at the terminal, everyone is refused. |
| `receive --overwrite`, `--skip-existing`, `--keep-both` | What to do with destination files that differ from the incoming ones: replace them, leave them (and not fetch them), or save the incoming one beside as `name (2).ext`. Without any, Carrick asks, or keeps both if nobody is at the terminal. |
| `receive --seed` | After finishing, keep passing files to other receivers. |
| `--relay URL` | Use your own relay (`CARRICK_RELAY`). `disabled` turns relays off. |
| `--relay-ca PEM` | Also trust the certificate authorities in this file (`CARRICK_RELAY_CA`), for a relay with a certificate from a private authority. |
| `--port PORT` | Listen on a fixed UDP port instead of a random one (`CARRICK_PORT`). If it is taken, Carrick says so and uses another. `auto` is a random one, whatever the window's Settings say. |
| `--no-upnp` | Do not ask the router to open the port, by UPnP, NAT-PMP or PCP (`CARRICK_NO_UPNP`). |
| `--public-addr IP[:PORT]` | The address this computer is reached at from outside, usually the router's public IP (`CARRICK_PUBLIC_ADDR`). It goes into the ticket. |
| `CARRICK_STUN` | Only as an environment variable: the servers asked which public address this computer has, as `HOST:PORT` separated by commas, or `off`. By default, four public ones, and none with a relay of your own. |
| `--ignore-date` | Copy although the date of this computer is wrong (`CARRICK_IGNORE_DATE`): it goes by the date of its servers. Without it, Carrick asks, or only says so if nobody is at the terminal. |
| `--threads N` | Worker threads. Low by default, so a long transfer does not take over the computer. |

## Getting through networks

Most of the time the two computers connect directly, even behind ordinary
home and office routers. Some offices go out to the Internet by two lines at
once, and show a different public address to different places; Carrick asks
the relays and a few public servers which addresses they see, several times,
tells the other side each one as soon as it is known, and remembers them for
the next time, so a direct path is still found.

When it cannot be, Carrick goes through a relay, and says why: which side
blocks direct connections (UDP), or that no direct path was found. By default
the relay is one of the free public iroh relays, which are rate-limited on
purpose: tens of KiB/s in our measurements. To find out more, turn on **Keep a
report when a copy goes through a relay** in Settings, Transfers (or `carrick
reports on`), best on both computers: see
[docs/relay-reports.md](docs/relay-reports.md). Two free ways around it:

- **Open one port** on the router of either side, and pass `--port` and
  `--public-addr`. The other side then connects directly, even from a strict
  network. Pick a port no other program uses: Settings offers 47820, which no
  service has registered (41641, for example, is Tailscale's).
- **Run a relay of your own** on a machine you already have, in a container,
  and pass `--relay`: [relay/README.md](relay/README.md). It is the only way
  through when both sides are behind mobile carriers that share one public
  address among many customers.

## Updates

On Windows, the window looks for a newer release on GitHub when it opens and
then once a day. When there is one, a notice under the tabs says so, with
**Update now** and **Later**; nothing is downloaded until you choose. Update
now downloads the installer, checks that it was signed with the author's
release key, whose public half is built into Carrick (an installer signed by
anyone else is never run), waits until no transfer is running on the
computer, in the window or in a terminal, installs it and opens again.
Unfinished transfers carry on as always.

Before installing, Carrick keeps the installer of the version you had, checked
the same way. **Go back**, under Updates in Settings, installs it again; transfers and
settings stay as they are. `carrick update` updates from a terminal,
`carrick update back` goes back, and **Look for new versions**, in Settings,
or `carrick update off` stops the looking. On Linux, and for a copy installed
for all users, Carrick only says that a new version is out.

## How it works

A transfer is an [iroh-blobs] hash sequence. Its first entry is a manifest
(names, sizes, modification times, empty folders) and the rest are the files,
each identified by its BLAKE3 hash, so the root hash pins every name and every
byte.

The **code** is four words from the [EFF large word list], about 52 bits. Run
through Argon2id it gives the sender's network identity for this transfer and
the key receivers must prove they hold. The receiver derives the same values,
finds the sender through iroh's DNS lookup and, at the same time, by asking
its own network (a UDP question to a multicast group and the broadcast
address, port 47819), and proves the key; only then does
the sender answer requests for data. A **ticket** carries the sender's
identity, a random 256-bit key, the root hash and the sender's addresses
instead: longer, but it needs no lookup service. Thanks to the question to the
network, a code works too between computers on the same network without the
Internet, so the window only gives codes.

Receivers run the same gate over their own store, which is how they serve one
another. Whatever the source, every piece is verified against the same root.

## Security

- Nobody without the code or ticket can find the transfer or ask for data.
- Relays and the lookup service never see content; they do see metadata (IP
  addresses, times, amounts).
- Anyone who has the code can receive the files. Give a code only to people
  you would give the files to.
- Carrick does not hide who talks to whom, and does not protect files at rest.

The details, and how to report a vulnerability, are in
[docs/security.md](docs/security.md).

## Privacy

Carrick has no account and sends nothing about you to its author.

- **On your computer** it keeps, in its data folder
  (`%LOCALAPPDATA%\Carrick\data` on Windows, `~/.local/share/carrick` on
  Linux, or `CARRICK_HOME`): a record of each transfer that is not finished or
  was finished on it (names, sizes, the folder, and the code or ticket, so it
  can continue after a restart), the last 100 finished transfers for the
  history, with the name and IP address of the other computer, the last five folders received into, light or dark, the style and
  the language, a log of how
  the window draws, and the installers kept for updating and going back. Keep
  that folder as private as the files you send: the code in a record lets
  anyone receive them while the transfer is on offer.
- **On the network** it talks to the other computer of a transfer, directly or
  through a relay, encrypted end to end, and tells it this computer's name,
  for its History (since 0.4.1), which also keeps the IP address. **Send
  anonymously** leaves both out of it; the other computer still connects to
  that address. To find each other and get past
  routers it uses n0's public relays and lookup service, or yours; they see
  addresses, times and amounts, never content
  ([Security](#security)).
- **Public STUN servers**, of Cloudflare, Google, Twilio and Nextcloud (since
  0.8.1): during a transfer Carrick asks them which public address they see
  it coming from. They learn that address and the time, and nothing about the
  transfer. `CARRICK_STUN=off` turns them off, and with `--relay` they are
  not asked. When a network turns out to have several public addresses, they
  are kept for 30 days in `networks.json`, in the data folder.
- **GitHub**, on Windows, when the window opens and once a day, to ask for the
  newest release, and to download an update and its signature only when you
  choose Update now, or by itself if you turn on Install new versions by
  themselves. Look for new versions, in Settings, turns the looking off.
- **Relay reports**, only if you turn them on: when a copy goes through a
  relay, a file on your computer says why. It holds network addresses and the
  names of both computers, never the code or anything about your files.
  Carrick does not send it to anyone; sharing it is your choice
  ([docs/relay-reports.md](docs/relay-reports.md)).
- Notifications are shown by your own system, on your computer.

## Limits

- A file that changed travels whole, even if only part of it changed.
- Pieces of one large file are not yet spread across receivers; whole files
  are.
- The sender has to stay online, or be resumed, until receivers finish.
- Symbolic links are not followed and not sent.
- Windows and Linux. macOS should build but is untested; there is no phone or
  web client.
- The window speaks nine languages; the terminal command, the installers and
  the errors that come from deeper in Carrick are in English.
- Check that a transfer finished on the other computer before you delete the
  original. Carrick never deletes your files, but it cannot know you have no
  other copy.

## Build from source

Requires Rust 1.91 or newer. `rust-toolchain.toml` pins the version the
releases and the CI are built with, and rustup installs it on first build.

```
cargo build --release
```

The installers, with the licences of every crate inside
(`THIRD-PARTY-LICENSES.txt`), are left in Cargo's target folder:

- **Windows**: `pwsh -File packaging\build-windows.ps1` builds
  `dist\carrick-<version>-setup.exe`, with [Inno Setup] 6, and signs it for
  updates with `carrick-sign` when the release key is on the computer. A
  build of your own, without that key, works the same but does not update
  itself to it.
- **Microsoft Store**: `pwsh -File packaging\build-msix.ps1` builds
  `dist\carrick-<version>-store.msix`, from the same code with the Cargo
  feature `store`: no looking for updates, its own version
  (`packaging/msix/version.txt`) and its own data folder. Who publishes it is
  in `packaging/msix/identity.psd1`. It is not in the Store yet.
- **Linux**: `sh packaging/build-deb.sh` builds a `.deb` in `debian/`,
  with [cargo-deb].

## Testing

```
cargo test
```

runs the transfers and drives the window from code, with no Internet and
without showing anything; the CI runs it on every push. What it covers, the
two tests ignored by default, and what was tried beyond them (100 GB with
both sides killed half way, a simulated network of NAT routers, the relay
container, the window on Linux, the installers) are in
[docs/testing.md](docs/testing.md). What changed in each version is in the
[changelog](CHANGELOG.md).

## Contributors

- [**johan-socarras**](https://github.com/johan-socarras): idea, design,
  testing and direction.
- **Claude** (Anthropic): the AI that wrote the code.

## Credits

Built on [iroh] and [iroh-blobs] by n0, and [egui]. The words in the codes are
the [EFF large word list] (CC BY 3.0 US), minus its four hyphenated words.

## License

Carrick is licensed under either of the [MIT licence](LICENSE-MIT) or the
[Apache License, Version 2.0](LICENSE-APACHE), at your option.

Carrick is provided as is, without warranty of any kind. The authors are not
liable for any loss or damage from its use, including lost or exposed data.

[iroh]: https://github.com/n0-computer/iroh
[iroh-blobs]: https://github.com/n0-computer/iroh-blobs
[egui]: https://github.com/emilk/egui
[EFF large word list]: https://www.eff.org/dice
[Inno Setup]: https://jrsoftware.org/isinfo.php
[cargo-deb]: https://github.com/kornelski/cargo-deb
