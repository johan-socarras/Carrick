# Changelog

What changes in each version of Carrick. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the versions
follow [Semantic Versioning](https://semver.org/). This repository's history starts at
0.1.5; the versions before it are listed for what they changed.

## [Unreleased]

This will be 1.0.0, on GitHub and in the Microsoft Store. Everything new is
off, or as before, until chosen.

### Added

- **Settings** has two more tabs, **Security** and **Network**.
- **Lock Send and Receive** (`carrick lock`): Windows Hello or a password
  before sending, receiving or adding files. It stops whoever sits down at the
  computer, not someone who knows it well: see
  [docs/security.md](docs/security.md#the-lock).
- **Ask me before anyone receives** (`carrick send --approve`): whoever has the
  code gets nothing, not even the list of files, until you say yes. 0.8.1 and
  earlier say meanwhile that the sender did not answer, and get in once
  allowed.
- A send can expire: after 1 hour, 24 hours or the first copy
  (`carrick send --expires`). Nobody new can receive it then; a copy that had
  started finishes, also after a restart, if it comes back within a day.
- The port can be chosen in the window, not only with `--port`; `--port auto`
  asks for a random one. When the port is in use, the transfer's card says so.
- Asking the router to open the port (UPnP, NAT-PMP, PCP) can be turned off,
  also with `--no-upnp`.
- On Windows, taking connections in on public networks can be turned off, with
  an administrator's permission. An update does not turn it back on.
- A build for the Microsoft Store, with no updater, as an MSIX package. It is
  not published yet.

### Changed

- With a fixed port, Carrick listens on it over IPv6 too; before, IPv6 kept a
  random one.

## [0.8.1] - 2026-12-28

### Fixed

- On a network that goes out to the Internet by several lines, a copy could
  stay on the relay because Carrick saw only one of them. It now asks more
  servers than the relays, more than once, tells the other computer each
  address as soon as it is known, and remembers them for the next time. It is
  the same in the window and in a terminal, with nothing to set.

### Changed

- To find those addresses, Carrick also asks public STUN servers of
  Cloudflare, Google, Twilio and Nextcloud, which see this computer's public
  address and the time, and nothing else. `CARRICK_STUN=off` turns them off,
  and with a relay of your own they are not asked.
- Relay reports say who was asked for this network's addresses, what each one
  saw and who did not answer, and the computer that sends also writes down
  the addresses it tried.

## [0.8.0] - 2026-12-27

### Added

- **Send anonymously**, for one send at a time (`carrick send --anonymous`):
  the other computer gets the word *Anonymous* instead of this one's name, and
  its Carrick writes down neither the name nor the IP address. The copy still
  goes directly, so the address is not hidden from the network. A receiver
  with 0.7.0 or older shows *Anonymous* too, but if it keeps relay reports,
  one may still hold the address.
- **History** also shows the IP address of the other computer, unless it was
  sent anonymously.

## [0.7.0] - 2026-12-27

### Added

- **Choose in PC…** can make a new folder, rename, order by name, date, type
  or size, and delete: always to the Recycle Bin or the Trash, after asking.
  Where there is none, as on a network drive, nothing is deleted.

### Changed

- **Choose in PC…** looks like the file explorer of the system: File Explorer
  on Windows, and Files, with large icons or a list, on Ubuntu. It looks the
  same in the Classic and Terminal styles.

## [0.6.0] - 2026-12-24

### Added

- When the date of a computer is so wrong that the other one cannot find it,
  Carrick now says so, with the date it has. It goes on by itself once the
  date is put right, or at once with **Copy anyway**, which goes by the date
  of its servers until Carrick closes; **Don't copy** pauses it. In a terminal
  it asks too, and `--ignore-date` answers beforehand.

### Changed

- **Stop offering and close**, in the question on closing, is now reddish.

## [0.5.0] - 2026-12-21

### Added

- **Relay reports**, off unless turned on under Settings, Transfers (or with
  `carrick reports on`). When a copy has gone through a relay for 10 seconds,
  Carrick writes down why in a file on this computer: the addresses tried,
  the network cards, the firewall and what changed later. **Save report…**
  on the transfer puts it in a file to share. It never holds the code or
  anything about the files, and Carrick sends it to nobody
  ([docs/relay-reports.md](docs/relay-reports.md)).
- What Carrick keeps and what it sends, under Privacy in Settings, About.

### Fixed

- In a narrow window, how much a receiver had was written over the "through a
  relay" tag. It now takes the next line when it does not fit.
- In some languages, such as Spanish, the buttons of a transfer did not fit
  in a narrow window and Cancel was cut off. They now take two lines.

## [0.4.2] - 2026-12-18

### Added

- A second style, **Terminal**, beside the one Carrick had, now called
  **Classic**: monospaced letters, thin square borders, `>` before each
  section, bars of blocks and buttons like `[ start sending ]`, in the blue
  and cyan of the icon. It is chosen under Style in Settings, General, and
  light and dark work with both.
- **Nine languages**: English, Spanish, Portuguese, French, German, Italian,
  Russian, simplified Chinese and Japanese. Under Language in Settings,
  General, each is written in its own words. Until one is chosen the window
  follows the system's language. Chinese and Japanese use the font the system
  has and are offered only where it is there. Dates, sizes and times follow
  the language. The terminal, the installers and the errors from the core stay
  in English.

### Changed

- The Settings tab at the top is a gear, the same in every language; its name
  shows when the pointer rests on it.

## [0.4.1] - 2026-12-17

### Changed

- **Settings** uses the width of the window, in tabs: General (starting with
  Windows, and light, dark or as the system is), Transfers, History, Updates
  and About. Each choice is a line with a switch on its right. Looking for new
  versions, **Update now** and **Go back** moved there, and so did About; the
  tabs at the top are now Transfers, History and Settings.
- **History** uses the width of the window too, and says much more of each
  transfer: when it started and ended, to the second; how long it took; the
  average and the fastest speed; the size and what travelled; the other
  computer's name; the route; the receivers or the folder; and how many times
  the connection dropped. **Show files** opens its folder, or says the folder
  is no longer there. Transfers from 0.4.0 show a dash where it kept nothing.
- What a transfer is doing (sending, receiving, sent, received) is a coloured
  tag before its name, so it no longer reads as part of the name.
- The **Code** box of Receive stands out: in the same blue box the sender
  sees the code in, with the words large.
- A send's card copies two things, each with its own button: **Copy code**
  for Carrick, and, under a line, the command for a terminal written out in
  full with **Copy terminal command**.
- **Choose in PC…** works like File Explorer: a click selects a line, Ctrl
  adds or removes one, Shift selects a range, a double click opens a folder or
  adds a file; the boxes still tick. Its window is called **Carrick explorer**
  and the box at the top of the list says **Select all**.
- **Start with Windows** comes on with the first install. Updating leaves it
  as it was.

### Added

- How many finished transfers **History** shows, in Settings: 3 unless
  changed, up to 100. Carrick keeps the last 100.
- **Add to send** pressed with nothing selected says so.
- **Install new versions by themselves**, under Updates, off unless turned
  on: a new version is downloaded, checked and installed when no transfer is
  running, without waiting for **Update now**. **Go back** turns it off.
- The two Carricks tell each other the name of their computer, for History.
  Older versions understand the message and leave the name out.

### Fixed

- On Windows in light mode, the title bar opened dark and stayed so until
  the window lost the focus; the same in Carrick explorer.
- The main buttons, disabled, could hardly be read in light mode.
- A long name or folder in the list to send pushed **Now** out of the window.

## [0.4.0] - 2026-12-16

### Changed

- The window was rethought from how it is used. It is one screen, wider
  (1000 by 700): on the left, **Send** and **Receive** with their form, which
  empties once a transfer starts; on the right, **Now**, **Interrupted** and
  **Finished**, live, so a transfer is followed beside where it was started.
  The code of a send is in its card. **History**, **Settings** and **About**
  are tabs at the top. Narrower than 760 pixels, it takes one column.
- One button, **Choose in PC…**, instead of Choose files and Choose folder. It
  opens Carrick's own browser, in a window of its own, where files and folders
  are ticked together, and kept ticked from one folder to another, with a
  search box like the system's.
- The four words also work on a network without the Internet: the receiver
  asks its own network for the sender as well as the lookup service. The
  "No Internet? Use a long code" box is gone; the long ticket stays in the
  terminal (`--ticket`).
- A receiver that disappears half way (a power cut, a killed program) is
  noticed in about 15 seconds instead of 35, and the sender's card stops its
  clock and no longer shows a route to it.
- The installer has the desktop shortcut ticked by default.
- Without `-v`, the terminal no longer shows iroh's
  "relay_recv_channel closed" when there is no Internet.

### Added

- **Pause**, **Resume** and **Cancel** on each transfer's card. Cancel asks
  first. A receiver that pauses tells the sender, whose card says where it
  stopped; a send someone already has in full offers **Stop offering**.
- When Carrick opens after a transfer was cut (a power cut, a restart), it
  says so, with **Resume all**.
- Closing the window while something runs asks: keep copying in the
  background, pause and close, or do not close. It tells copies apart from
  sends that are only on offer, which nobody is copying.
- An icon next to the clock while the window is open: keeping on copying in
  the background hides the window there, and a click brings it back. On Linux
  through D-Bus (KDE, or GNOME with the AppIndicator extension).
- **Settings**: start with Windows (or at login on Linux), resume interrupted
  transfers by themselves, notifications, open the folder when something
  arrives, and ask before closing.
- **Open in Explorer** (**Open folder** on Linux) on a finished receive.
- Pressing **Start sending** or **Start receiving** with something missing
  says what, beside the button.
- Files and folders can be added to a send that is already offered, or
  paused, under the same code: **+ Add files…** on its card, or
  `carrick add <ID> <PATH>...` for a stopped send. Receivers copying it get
  them too without starting again, and whoever already has everything gets
  only the new ones by entering the code again. Receivers of an older
  version finish what they had and do not get the new files. A send with a
  long ticket cannot grow.
- The Windows installer lets Carrick through Windows Firewall. When the rules
  are missing or something blocks Carrick, it asks once for administrator
  rights, takes away the rules that block Carrick's two programs and lets them
  take UDP in on any kind of network, so copies on the same network go direct
  instead of through the relay. Saying no leaves Carrick installed as before.
  Uninstalling takes the rules away.

## [0.3.4] - 2026-12-04

### Changed

- Updates on Windows only when you choose. The window still looks for a new
  version when it opens and once a day, but now it only says so, under the
  tabs and under About, with Update now and Later; nothing is downloaded until
  you press Update now. The setting "Update by itself" is now "Look for new
  versions". Copies of 0.3.3 and older still update by themselves to this
  version, once.

### Added

- Go back. Before updating, Carrick keeps the signed installer of the version
  you had, downloaded from its own release and checked; Go back, under About,
  or `carrick update back` installs it again. Transfers and settings stay as
  they are.
- A Privacy section in the README: what Carrick keeps on your computer and
  whom it talks to.

## [0.3.3] - 2026-12-04

### Fixed

- On a Linux Wayland desktop, such as Ubuntu's, files can now be dropped on the
  window. winit, which makes the window, does not take dropped files
  under Wayland, so the window now opens through XWayland when the desktop
  has it. `CARRICK_WAYLAND=1` keeps it on Wayland, without dropping.

## [0.3.2] - 2026-12-04

### Fixed

- In Windows Terminal, the progress bar of `carrick receive` no longer piles up
  when the window is resized, and messages such as "Interrupted" or
  "Connected" no longer land on top of it or leave "Looking for the sender…"
  behind. The bar now moves the cursor and clears its line with the
  terminal's own escape sequences, the same in Windows Terminal, the classic
  console and Linux, and works out how many rows its line takes at the
  window's current width before clearing it.
- On Windows, notifications come from "Carrick", with its icon, instead of
  "Windows PowerShell". Carrick registers its name for notifications for the
  current user the first time it shows one, and the uninstaller removes it.
  Turning off PowerShell's notifications no longer silences Carrick's.
- On Windows, `carrick.exe` and `carrick-gui.exe` carry Carrick's icon and
  name, so the Explorer and the taskbar show them, and the installer gives
  "Installed apps" and "Programs and Features" the icon instead of a blank
  one.
- `--port` now gets the port from a home router with UPnP turned on: Carrick
  asks the router directly instead of only searching by multicast, which on
  Windows could go out through the wrong network adapter.

## [0.3.1] - 2026-11-30

No changes to how Carrick works. This release is the first one that copies of
0.3.0 on Windows install by themselves, to check that updating works outside
the test bench.

## [0.3.0] - 2026-11-30

### Added

- Carrick updates itself on Windows. The window looks on GitHub for a newer
  release when it opens and then once a day, downloads it, checks that it is
  signed with the author's release key (an installer signed by anyone else is
  never run), waits until no transfer is running on the computer, installs it
  silently and opens again. **Update by itself** under About turns it off;
  `carrick update` does it from the terminal (`check`, `on`, `off`). On Linux,
  and for a copy installed for all users, it only says a new version is out.
  Copies from before 0.3.0 need this version installed by hand once.
- A receive waits up to 10 seconds for a direct path before the copy starts,
  instead of starting through the relay at once. If no direct path comes,
  it starts through the relay and still moves over by itself when one
  appears.
- When a transfer goes through the relay, both sides say why: which network
  blocks direct connections (UDP), or that no direct path was found and how
  many Internet lines each network has. Each side tells the other how its
  network looks, inside the encrypted connection. Versions before 0.3.0 keep
  working with it; they just do not tell.

### Fixed

- A network that goes out to the Internet by several lines, as some offices
  do, no longer leaves a transfer on the slow public relay. iroh kept only
  one of the public addresses the relays saw, and the other computer could
  not reach the line it was not told about. Carrick now asks the relays
  itself, every time it sends or receives, and announces every address they
  see. Before, the same could only be done by hand with `--public-addr`.

## [0.2.0] - 2026-11-25

### Added

- Sends wait in line. Starting a send while another is on offer puts the new
  one in line instead of sharing the connection with it; its four-word code
  works at once, and the other computer waits and starts by itself when its
  turn comes. **Send this first** lets one go ahead: the send in front pauses,
  its receivers wait, and it carries on by itself after.
- A history of the last three transfers that ended well on this computer,
  from the window or the terminal, under **Show history** in Transfers: what
  it was, how many files and how large, when, how long it took, the average
  speed, whether it went directly, and where it was saved.
- The window shows the transfers a terminal (or another window) is running on
  the same computer, with their progress, speed and route, instead of
  offering to continue them. A transfer can only run once on a computer:
  `carrick resume` leaves the running ones alone, `carrick cancel` refuses
  them, and `carrick list` marks them `running`.
- **Copy command** next to **Copy** puts the whole `carrick receive …`
  command on the clipboard, for a terminal on the other computer.
- **Save to** opens with the folder used last time, also after a restart, and
  its arrow offers the last five folders; the cross takes one off the list.

### Changed

- The window takes the colours of the icon: its blue-to-cyan on the main
  buttons, the progress bars and the selected tab, the icon itself where the
  name was, the code in a box of its own, and how data travels (directly or
  through a relay) as a coloured label.
- Under Transfers, only what is being copied now; what ended goes to the
  history.
- In the window, the ticket is now called a long code, and its option says
  what it is for: "No Internet? Use a long code instead of four words".

### Fixed

- A send that someone had received in full no longer stays under Unfinished
  once stopped or closed, to be offered again for nobody. A send offered
  until stopped now ends when it is stopped, if anyone has everything.
- The terminal's progress bar stays on one line when the window is resized.
  It used to fill the whole width, and a resize split it and left pieces of
  old lines behind; in the classic Windows console every update also went to
  a new line.
- A folder's hidden `desktop.ini` (and `Thumbs.db`) arrives hidden, instead of
  showing up as a stray file in the destination.
- `CARRICK_NO_NOTIFY=1` is accepted (so are `yes`, `on`, `0` and the rest);
  before, only `true` or `false` were, and the terminal refused to start.

## [0.1.8] - 2026-11-24

### Changed

- A new icon: two arrows, blue and white, tied in one knot on their way across,
  after the carrick bend the program is named after. The window, the Start
  menu, the installer and the Linux menu all use it.
- The `.deb` is built on Ubuntu 24.04, so it installs on 24.04 and newer,
  and it comes with the release.

## [0.1.7] - 2026-11-23

### Fixed

- The links in the window's About screen open in the system's browser. They
  were drawn and could be clicked, but opened nothing.

## 0.1.6 - 2026-11-23

### Added

- The credit for the EFF Large Wordlist for Passphrases (CC BY 3.0 US), the
  source of the words in the codes, in About and at the top of
  `THIRD-PARTY-LICENSES.txt`.

## 0.1.5 - 2026-11-23

### Added

- Light and dark modes, or as the system is, from the buttons at the top right
  of the window. The window remembers the choice.
- An About screen: version, copyright, the MIT and Apache 2.0 licence texts,
  the repository, and a button that opens the third-party licences.
- `carrick --version` gives the copyright, the licence and the repository.

## 0.1.4 - 2026-11-23

### Added

- What to do with files the destination already has, when they differ from
  the incoming ones: replace them, skip them (they are not downloaded either)
  or keep both, saving the incoming one as `name (2).ext`. By default Carrick
  asks, in the window and in the terminal; `--overwrite`, `--skip-existing`
  and `--keep-both` answer in advance. The answer is kept for the rest of the
  transfer, also after a restart.

## 0.1.3 - 2026-11-23

### Added

- The speed now and on average, the time left at the average speed, and the
  time taken, on both sides and for each receiver.
- Forget an unfinished transfer from the Transfers screen, after a
  confirmation; finished ones can be removed from the list.

### Changed

- Each file goes to its folder as soon as it is complete and verified,
  instead of all of them at the end. A stopped transfer keeps every file that
  had arrived whole, and continuing trusts them without reading them again.

### Fixed

- Long names no longer push the buttons of a transfer card out of the window.

## 0.1.2 - 2026-11-23

### Fixed

- The window survives a graphics driver that crashes while it starts: it
  tries each way of drawing in a child process and keeps the first that
  works.

## 0.1.1 - 2026-11-23

### Fixed

- The window opens on computers where the graphics card cannot be used. It
  falls back from the graphics card to OpenGL and then to the software
  renderer, and if nothing works it says so in a message instead of closing
  without a word. It notes how it draws in `carrick-gui.log`.

## 0.1.0 - 2026-11-23

The first version.

### Added

- Send files and folders with a four-word code, or with a ticket that needs no
  lookup service. Directly between the two computers when the networks allow
  it, through a relay when they do not; encrypted end to end and verified
  piece by piece against the transfer's root hash.
- Transfers carry on by themselves after a dropped connection, a closed
  program or a reboot, from the last verified piece; `carrick resume`, and
  `carrick autostart` to run it at sign-in.
- Files the destination already holds, identical, do not travel.
- Several receivers at once, which pass finished files to one another.
- The computer is kept awake during a transfer, and a system notification
  says when it ends.
- A fixed UDP port (`--port`) and a public address in the ticket
  (`--public-addr`), for a direct connection through a router with one port
  open; and a relay of your own in a container (`relay/`).
- A window with Send, Receive and Transfers screens, on the same core as the
  terminal command.
- Installers for Windows (per user, without administrator rights) and a
  `.deb` for Ubuntu and Debian, with the licences of every crate inside.

[0.7.0]: https://github.com/johan-socarras/Carrick/releases/tag/v0.7.0
[0.6.0]: https://github.com/johan-socarras/Carrick/releases/tag/v0.6.0
[0.5.0]: https://github.com/johan-socarras/Carrick/releases/tag/v0.5.0
[0.4.2]: https://github.com/johan-socarras/Carrick/releases/tag/v0.4.2
[0.4.1]: https://github.com/johan-socarras/Carrick/releases/tag/v0.4.1
[0.4.0]: https://github.com/johan-socarras/Carrick/releases/tag/v0.4.0
[0.3.4]: https://github.com/johan-socarras/Carrick/releases/tag/v0.3.4
[0.3.3]: https://github.com/johan-socarras/Carrick/releases/tag/v0.3.3
[0.3.2]: https://github.com/johan-socarras/Carrick/releases/tag/v0.3.2
[0.3.1]: https://github.com/johan-socarras/Carrick/releases/tag/v0.3.1
[0.3.0]: https://github.com/johan-socarras/Carrick/releases/tag/v0.3.0
[0.2.0]: https://github.com/johan-socarras/Carrick/releases/tag/v0.2.0
[0.1.8]: https://github.com/johan-socarras/Carrick/releases/tag/v0.1.8
[0.1.7]: https://github.com/johan-socarras/Carrick/releases/tag/v0.1.7
