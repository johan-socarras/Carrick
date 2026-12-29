# Relay reports

Off unless you turn them on, kept on your computer, and never sent by Carrick.
The rest of what Carrick keeps and sends is in
[Privacy](../README.md#privacy). This page describes how the program works; it
is not a contract.

A copy that cannot go directly goes through a relay, slowly. To find out why,
Carrick can keep a report. It is a choice of each computer: **Settings,
Transfers, Keep a report when a copy goes through a relay**, or `carrick
reports on` in a terminal. It counts for copies that start after that.

With it on, a file is written only when a copy has gone through a relay for
10 seconds. A copy that goes directly leaves none.

**What a report holds:**

- the version of Carrick, the system, and dates and times;
- the names of both computers, and a short identifier of the other one made
  for that transfer;
- network addresses, inside and public, of both computers, and which were
  tried;
- the network cards of this computer, the kind of network Windows gives it,
  its ways out to the Internet, and what the firewall does with Carrick;
- which relay was used, and when the path changed;
- who was asked for the public addresses of this network, what each one saw,
  and who did not answer.

Both sides say which addresses they tried. On the computer that sends to
several others at once, the tries of all of them can show in one report.

A receive that was sent anonymously leaves no report on the receiver's
computer.

**What it does not hold:** the code or ticket, any key, or the name, size or
content of your files.

**Where it goes:** to the `relay-reports` folder inside Carrick's data folder
(`%LOCALAPPDATA%\Carrick\data` on Windows, `~/.local/share/carrick` on Linux),
and nowhere else. Carrick does not send it. The last 10 are kept, of 256 KB at
most each; you can delete them at any time. **Save report…** on a
transfer puts a copy where you choose. Sharing it is up to you: read it first,
because it describes your network, and at work ask whoever runs it if in
doubt.

Turning the choice off stops new reports; the ones already written stay until
you delete them. Uninstalling Carrick does not delete its data folder.
