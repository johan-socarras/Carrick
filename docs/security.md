# Security

What Carrick protects, how, and what it leaves to you.

## How a transfer is protected

- **Encrypted end to end.** Every connection is QUIC with TLS 1.3, between
  the two computers' own keys ([iroh]). A relay, when one is needed, forwards
  packets it cannot read.
- **Only someone with the code or ticket gets in.** The sender answers no
  request for data until the other side proves it holds the transfer's key,
  with a keyed BLAKE3 token bound to both endpoints. Without it, the sender
  cannot even be found.
- **Every piece is verified before it is written.** A transfer is an
  [iroh-blobs] hash sequence: a manifest (names, sizes, modification times,
  empty folders) and the files, each identified by its BLAKE3 hash. Data
  travels as verified streams, and each 16 KiB group is checked against the
  root hash on arrival. A damaged or forged piece is never saved, whoever sent
  it: the sender, another receiver or a relay.
- **The receiver does not trust the sender with its disk or its memory.** The
  file list and the manifest have size limits that are checked before they
  are downloaded; names are checked so nothing can be written outside the
  destination folder; and on Windows, names the system reserves (`CON`,
  `NUL`, `COM1`…) are saved with a `_` after them.
- **A send that grows cannot change what it already offered.** When files
  are added, the sender makes a new root whose list starts with the old one,
  unchanged. A receiver that already knows the transfer takes the new root
  only after checking that: the same files, in the same order, with the same
  hashes, come first. Anything else under the same code is refused, as
  before. A ticket names its root, so a send with a ticket cannot grow.

## The code

A code is four words from the [EFF large word list], about 52 bits. Run
through Argon2id (64 MiB) it gives a seed, and from the seed come the
sender's network identity for this transfer and the key receivers must prove
they hold. The receiver derives the same values, finds the sender by that
identity through iroh's DNS lookup service, and proves the key.

The receiver also asks its own network for that identity: a UDP message to a
multicast group of the local range (239.255.76.43, port 47819) and to the
broadcast address, which routers do not pass on. The sender with that
identity answers with its addresses. The identity is a public key and is
not secret; the connection that follows is checked against it and still has
to prove the key, so a forged answer can only point at an address that fails.
What others on the same network learn is that a Carrick transfer is being
looked for, and the sender's local addresses.

On Windows the installer lets Carrick's two programs take UDP in through
Windows Firewall, on any kind of network, after asking for administrator
rights. That opens nothing new to strangers: what arrives must still be a
connection that proves the transfer's key, and anything else is dropped. The
rules name only Carrick's programs in the folder it was installed to, and go
away when Carrick is uninstalled. **Accept connections on public networks**,
in Settings, Network, takes public networks out of those rules, and out of any
rule Windows wrote to allow Carrick there.

## Listening, and for how long

Carrick listens only while a transfer runs: on one UDP port, over IPv4 and
IPv6, random unless one is chosen in Settings or with `--port`; and, on a send
with a code, on port 47819 of the local network, described above. A fixed port
makes a firewall rule possible; it does not hide anything, and the proof of the
key is asked for on any port. With UPnP off, nothing is asked of the router.

A send can expire. The sender itself refuses whoever comes after that, even
with the right code, and remembers who had started so that only they can
finish. It does not take back what was received, nor stop a receiver from
passing files on. The moment is kept in the transfer's record: whoever can
write in the sender's data folder can change it.

## Asking before anyone receives

With **Ask me before anyone receives**, holding the code is not enough. After
proving the key, a receiver is kept waiting, and is told nothing of the
transfer: not its name, its size or its root hash. The question shows the
address its connection comes from, which is checked, and the name it gives
itself, which is not. The answer is tied to that receiver's endpoint key, so it
holds after a cut or a restart and for nobody else; it is kept in the
transfer's record. At most eight wait at once.

Receivers normally pass pieces to one another. On such a send they do not:
the sender tells nobody of the others, and a receiver of 1.0.0 or later does
not open to any. One of 0.8.1 or earlier still answers whoever has the code and
knows its random address, which the sender gives to no one.

0.8.1 and earlier cannot be told to wait: they say the sender did not answer,
and try again until they are let in.

## The lock

**Lock Send and Receive** is for a computer that others also use. It stops
whoever sits down at it, not someone who knows it well: with your session open
they can delete the lock's file, run another copy of Carrick, or use another
program. The codes of sends already on offer stay in sight.

- There is one lock per user, in `.carrick/lock.json` in the user's folder as
  the system knows it. Neither `CARRICK_HOME`, nor `HOME`, nor another window,
  nor another copy of Carrick avoids it.
- Only an Argon2id hash of the password is kept (64 MiB, 3 passes, a random
  salt). Wrong tries are counted in that file before each is looked at, so
  they add up across windows and terminals: after five, a minute's wait.
- Each window remembers being unlocked in its own memory only, by two clocks,
  and forgets it when the password changes.
- If the file is damaged, or missing where the lock had been on, Carrick stays
  locked.
- With Windows Hello, Windows asks and Carrick gets a yes or a no.
- Setting a forgotten password again takes Windows Hello or, where there is
  none, the credentials window of Windows, for the user of the session and no
  other. What is typed there goes to Windows sealed; Carrick does not open it.
  Whoever knows the PIN of Windows can therefore set it again. On Linux it
  takes `sudo`, and Carrick goes back to being the user before writing.

Guessing a code blind takes on the order of 2^52 Argon2id computations, each
of them slow on purpose.

## The ticket

A ticket (`carrick send --ticket`) carries the sender's identity, a random
256-bit key, the root hash of the content and the sender's addresses. It is
longer than a code, but it needs no lookup service, it pins the content, and
it cannot be used to pose as the sender.

## A computer with the wrong date

The relays and the lookup service are reached over TLS, and their
certificates have dates. When a transfer starts, Carrick asks the lookup
service for the date; only for that one question, a certificate is let
through if its dates are all that is wrong with it. If the computer's own
date is days off, Carrick says so and asks. After *Copy anyway*, and until
Carrick closes, certificates are checked by the date the lookup service gave
instead of the computer's; who signed them and for which name is checked as
always. Someone able to answer in its place could at most make an expired
certificate of theirs pass: the transfer itself does not rely on those
certificates, but on the two computers' own keys.

## Updates

Carrick installs an update only if the installer carries a valid Ed25519
signature from the release key, whose public half is built into every copy
(`crates/carrick-core/src/update-key.pub`). The private key stays on the
author's computer, outside this repository. What is signed is
`carrick-update-v1`, the version and the BLAKE3 hash of the installer, so a
signature holds only for that installer and that version, and an older
signed installer cannot be offered as a newer one; only newer versions are
offered. An installer that does not check out is not run, even if it comes
from this repository's releases. Carrick only installs when the person
chooses to: the window looks once a day and says when there is a new version,
and nothing is downloaded until they press Update now (`carrick update off`
stops the looking). Going back installs the one earlier version kept on the
computer: the installer of the version that was left, downloaded from its own
release and checked the same way before the update, and only when the person
chooses Go back.

Each side of a transfer also tells the other, inside the encrypted
connection, whether its network lets UDP out and by which public addresses it
goes out, so that both can say why a transfer goes through a relay. The
addresses are the same the other side already sees to connect. An anonymous
send leaves its own out.

The copy for the Microsoft Store is built without any of this: it has no
updater, and only the Store updates it.

## What it does not protect

- **Anyone with the code can receive the files**, and could pose as the
  sender to another receiver of the same code. Give a code only to people you
  would give the files to; use a ticket when that matters.
- **Relays and the lookup service see metadata**: IP addresses, times and
  how much is transferred. Never content. Run your own relay
  ([relay/README.md](../relay/README.md)) to keep that metadata on your side.
- Carrick does not hide who talks to whom. **Send anonymously** keeps the
  sender's name from being sent, and the receiver's Carrick from writing down
  the sender's address in its History or in a relay report. It is not a way to
  hide from the receiver: the two computers still connect to each other, so
  other tools there can see the address, and an altered or older Carrick can
  keep it.
- Carrick does not protect files at rest, on either computer. While a
  transfer is unfinished, its verified pieces wait in a hidden
  `.carrick-<id>` folder inside the destination.

## Reporting a vulnerability

Please do not open a public issue. Write to the owner of this repository
through GitHub, with the version (`carrick --version`) and the steps to
reproduce it.

[iroh]: https://github.com/n0-computer/iroh
[iroh-blobs]: https://github.com/n0-computer/iroh-blobs
[EFF large word list]: https://www.eff.org/dice
