//! Relay reports: what this computer's network looked like when a copy could
//! not go directly, written down so someone can find out why.
//!
//! Off unless the person turns it on (Settings, Transfers in the window;
//! `carrick reports on` in the terminal). While it is on, each connection to
//! the other computer is watched, in memory; only when its data has gone
//! through the relay for `net::DIRECT_WAIT` is a file written, and what
//! happens later is added to it. A copy that goes directly leaves nothing.
//!
//! The files stay in Carrick's data folder. Nothing here sends them anywhere.
//! They hold network addresses and the names of the two computers, and never
//! the code, a key, or the name or content of a file.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Write,
    net::{SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result};
use iroh::{
    endpoint::{Connection, PathEvent, Side},
    Endpoint, EndpointId, TransportAddr, Watcher,
};
use n0_future::{task::AbortOnDropHandle, StreamExt};
use tokio::sync::{broadcast, watch};
use tracing::field::{Field, Visit};
use tracing_subscriber::{filter::FilterFn, layer::Context as LayerContext, registry::LookupSpan, Layer};

use crate::{
    events::{emit, Event, EventTx},
    home::{computer_name, now_secs, Home},
    net::{NetSummary, DIRECT_WAIT},
};

/// How many reports are kept; the oldest goes when another is written.
pub const KEPT: usize = 10;
/// A report stops growing here.
const MOST_BYTES: u64 = 256 * 1024;
/// How often what has no event of its own is looked at.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How long the system is given to describe its network.
const SYSTEM_LIMIT: Duration = Duration::from_secs(45);

// ------------------------------------------------------------ the choice

fn setting_file(home: &Home) -> PathBuf {
    home.root().join("relay-reports.setting")
}

/// Whether reports are kept: only if the person turned them on.
pub fn enabled(home: &Home) -> bool {
    std::fs::read_to_string(setting_file(home)).is_ok_and(|s| s.trim() == "on")
}

pub fn set_enabled(home: &Home, on: bool) -> Result<()> {
    std::fs::write(setting_file(home), if on { "on" } else { "off" }).context("save the choice about relay reports")
}

/// Where the reports are.
pub fn folder(home: &Home) -> PathBuf {
    home.root().join("relay-reports")
}

// --------------------------------------------- the addresses iroh tries

/// One round of trying to reach the other computer directly.
#[derive(Debug, Clone, Default)]
struct Round {
    /// The other computer, in short.
    remote: String,
    /// The addresses of this computer it was told to try, and the other's
    /// that were tried from here.
    ours: String,
    theirs: String,
}

/// iroh says which addresses it tries only in its log, so that one line of
/// it is listened to (see `listen`).
const ROUND: &str = "iroh::_events::qnt::init";
/// Only the side that receives starts rounds. The side that sends answers
/// with its own tries, which show only as this line for each packet, from the
/// QUIC library, with the address in `dst`.
const TRY: &str = "noq_proto::connection";

fn tries() -> &'static broadcast::Sender<SocketAddr> {
    static TRIES: OnceLock<broadcast::Sender<SocketAddr>> = OnceLock::new();
    TRIES.get_or_init(|| broadcast::channel(256).0)
}

fn is_try(meta: &tracing::Metadata<'_>) -> bool {
    meta.target() == TRY && meta.is_event() && meta.fields().field("dst").is_some()
}

/// Reads the address out of a line of `TRY`.
#[derive(Default)]
struct Try {
    probe: bool,
    to: Option<SocketAddr>,
}

impl Visit for Try {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.probe = format!("{value:?}").contains("NAT probe"),
            "dst" => {
                let text = format!("{value:?}");
                self.to = text.parse().ok().or_else(|| {
                    // As a tuple of address and port: (203.0.113.7, 5000).
                    let (ip, port) = text.trim_matches(['(', ')']).split_once(", ")?;
                    Some(SocketAddr::new(ip.parse().ok()?, port.parse().ok()?))
                });
            }
            _ => {}
        }
    }
}

fn rounds() -> &'static broadcast::Sender<Round> {
    static ROUNDS: OnceLock<broadcast::Sender<Round>> = OnceLock::new();
    ROUNDS.get_or_init(|| broadcast::channel(64).0)
}

struct Rounds;

impl Visit for Round {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let text = format!("{value:?}");
        match field.name() {
            "remote" => self.remote = text,
            "local_candidates" => self.ours = text,
            "remote_candidates" => self.theirs = text,
            _ => {}
        }
    }
}

impl<S: tracing::Subscriber> Layer<S> for Rounds {
    fn on_event(&self, event: &tracing::Event<'_>, _: LayerContext<'_, S>) {
        if event.metadata().target() != ROUND {
            if tries().receiver_count() > 0 {
                let mut one = Try::default();
                event.record(&mut one);
                if let Some(to) = one.to.filter(|_| one.probe) {
                    let _ = tries().send(SocketAddr::new(to.ip().to_canonical(), to.port()));
                }
            }
            return;
        }
        if rounds().receiver_count() > 0 {
            let mut round = Round::default();
            event.record(&mut round);
            let _ = rounds().send(round);
        }
    }
}

/// What a program adds to its log so that reports can tell which addresses
/// were tried. It takes those two lines and nothing else, and keeps them only
/// while a connection is watched.
pub fn listen<S>() -> impl Layer<S>
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    let only = FilterFn::new(|meta| meta.target() == ROUND || is_try(meta)).with_max_level_hint(tracing::level_filters::LevelFilter::TRACE);
    Rounds.with_filter(only)
}

/// `listen` for a program that keeps no log of its own.
pub fn listen_alone() {
    use tracing_subscriber::layer::SubscriberExt;
    let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry().with(listen()));
}

// ----------------------------------------------------------- the reports

/// Keeps the reports of one transfer.
#[derive(Debug, Clone)]
pub struct Reports {
    home: Home,
    /// The report of each computer, so that connecting again adds to it.
    files: Arc<Mutex<HashMap<EndpointId, PathBuf>>>,
}

/// What is known when a connection starts.
#[derive(Debug, Clone, Default)]
pub struct About {
    /// The other computer's name, when it says it.
    pub computer: Option<String>,
    /// How the other computer says its network is.
    pub theirs: Option<NetSummary>,
    /// Anything else, a line each.
    pub notes: Vec<String>,
}

impl Reports {
    pub fn new(home: &Home) -> Self {
        Self { home: home.clone(), files: Arc::default() }
    }

    /// Watches a connection for as long as the handle lives, if the person
    /// wants reports. `receiver` names it in the event when this is the sender.
    pub(crate) fn watch(
        &self,
        endpoint: &Endpoint,
        conn: &Connection,
        mine: watch::Receiver<NetSummary>,
        about: About,
        receiver: Option<String>,
        events: EventTx,
    ) -> Option<AbortOnDropHandle<()>> {
        if !enabled(&self.home) {
            return None;
        }
        // Subscribed now, so nothing of the first moments is missed.
        let tried = (rounds().subscribe(), tries().subscribe());
        let work = follow(self.clone(), endpoint.clone(), conn.clone(), mine, about, receiver, events, tried);
        Some(AbortOnDropHandle::new(tokio::spawn(work)))
    }

    /// The file for this computer, and whether it is new.
    fn file(&self, remote: EndpointId) -> std::io::Result<(PathBuf, bool)> {
        let mut files = self.files.lock().expect("lock");
        if let Some(path) = files.get(&remote).filter(|p| p.is_file()) {
            return Ok((path.clone(), false));
        }
        let dir = folder(&self.home);
        std::fs::create_dir_all(&dir)?;
        prune(&dir, KEPT - 1);
        let stamp = utc(now_secs()).replace([':', '-'], "").replace(' ', "-");
        let path = dir.join(format!("relay-report-{stamp}-{}.txt", remote.fmt_short()));
        files.insert(remote, path.clone());
        Ok((path, true))
    }
}

/// Deletes the oldest reports until `keep` are left.
fn prune(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut reports: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("relay-report-"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    reports.sort();
    for (_, path) in reports.iter().take(reports.len().saturating_sub(keep)) {
        let _ = std::fs::remove_file(path);
    }
}

/// What has been seen of one connection: in memory until there is a reason
/// to write it, in its file from then on.
struct Log {
    started: Instant,
    head: String,
    lines: Vec<String>,
    file: Option<PathBuf>,
}

impl Log {
    fn say(&mut self, text: impl AsRef<str>) {
        let line = format!("{:>7.1}s  {}", self.started.elapsed().as_secs_f64(), text.as_ref());
        match &self.file {
            Some(path) => append(path, &line),
            // The first moments matter most: later ones are dropped.
            None if self.lines.len() < 400 => self.lines.push(line),
            None => {}
        }
    }

    fn save(&mut self, reports: &Reports, remote: EndpointId) -> std::io::Result<PathBuf> {
        let (path, new) = reports.file(remote)?;
        let text = format!("{}\n{}\n", self.head, std::mem::take(&mut self.lines).join("\n"));
        if new {
            std::fs::write(&path, format!("{}\n{text}", preface()))?;
        } else {
            append(&path, &format!("\n======== connected again ========\n{text}"));
        }
        self.file = Some(path.clone());
        Ok(path)
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        if self.file.is_some() {
            self.say("The connection ended, or the copy did.");
        }
    }
}

/// Adds to a report, unless it was deleted meanwhile or is full.
fn append(path: &Path, text: &str) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() < MOST_BYTES) {
        if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(path) {
            let _ = writeln!(file, "{text}");
        }
    }
}

fn preface() -> String {
    format!(
        "Carrick relay report\n\
         \n\
         Written because a copy went through a relay instead of directly. This file\n\
         is only on this computer: Carrick does not send it to anyone. It holds\n\
         network addresses and the names of the computers. It does not hold the\n\
         code, any key, or the name or content of any file. Read it before sharing it.\n\
         \n\
         Carrick {} on {} {}, computer {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        computer_name().unwrap_or_else(|| "(no name)".into()),
    )
}

#[allow(clippy::too_many_arguments)]
async fn follow(
    reports: Reports,
    endpoint: Endpoint,
    conn: Connection,
    mine: watch::Receiver<NetSummary>,
    about: About,
    receiver: Option<String>,
    events: EventTx,
    (mut tried, mut answered): (broadcast::Receiver<Round>, broadcast::Receiver<SocketAddr>),
) {
    let remote = conn.remote_id();
    let sends = conn.side() == Side::Server;
    let short = remote.fmt_short().to_string();
    let mut head = format!(
        "Started: {} UTC\nThis computer: {}\nThe other computer: {} ({short})\nIt says of its network: {}",
        utc(now_secs()),
        if conn.side() == Side::Client { "receives" } else { "sends" },
        about.computer.as_deref().unwrap_or("(did not say its name)"),
        about.theirs.as_ref().map(summary).unwrap_or_else(|| "nothing (an older Carrick)".into()),
    );
    for note in &about.notes {
        head.push('\n');
        head.push_str(note);
    }
    let mut log = Log { started: Instant::now(), head, lines: Vec::new(), file: None };

    let mut changes = conn.path_events();
    for path in &conn.paths() {
        log.say(format!("path open: {}{}", show(path.remote_addr()), if path.is_selected() { " (in use)" } else { "" }));
    }
    let mut seen = Seen::default();
    let mut look = tokio::time::interval(LOOK_EVERY);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Since when data has gone through the relay without a break.
    let mut relayed: Option<Instant> = relayed(&conn).then(Instant::now);
    loop {
        let due = relayed.filter(|_| log.file.is_none()).map(|since| since + DIRECT_WAIT);
        tokio::select! {
            change = changes.next() => match change {
                Some(change) => {
                    if let Some(line) = describe(&change) {
                        log.say(line);
                    }
                }
                // The connection is over.
                None => break,
            },
            round = tried.recv() => match round {
                Ok(round) if round.remote == short => seen.round(&round, &mut log),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
            to = answered.recv(), if sends => {
                // Lagging loses repetitions, not addresses.
                if let Ok(to) = to {
                    seen.answered(to, &mut log);
                }
            }
            _ = look.tick() => seen.look(&endpoint, &conn, &mine, &mut log).await,
            _ = async { tokio::time::sleep_until(due.expect("a moment").into()).await }, if due.is_some() => {
                seen.look(&endpoint, &conn, &mine, &mut log).await;
                log.say(format!("Still through the relay after {} s: this report is written.", DIRECT_WAIT.as_secs()));
                match log.save(&reports, remote) {
                    Ok(path) => {
                        emit(&events, Event::RelayReport { receiver: receiver.clone(), path: path.clone() });
                        // Asked only now: it takes seconds, and nobody
                        // needs it when the copy goes directly.
                        std::thread::spawn(move || append(&path, &system_network()));
                    }
                    Err(e) => {
                        tracing::warn!("cannot write a relay report: {e}");
                        return;
                    }
                }
            }
        }
        relayed = if self::relayed(&conn) { relayed.or_else(|| Some(Instant::now())) } else { None };
    }
}

fn relayed(conn: &Connection) -> bool {
    (&conn.paths()).into_iter().any(|p| p.is_selected() && p.is_relay())
}

fn describe(change: &PathEvent) -> Option<String> {
    Some(match change {
        PathEvent::Opened { remote_addr, local_addr, .. } => format!("path open: {} from {local_addr:?}", show(remote_addr)),
        PathEvent::Selected { remote_addr, .. } => format!("DATA NOW GOES by {}", show(remote_addr)),
        PathEvent::Closed { remote_addr, last_stats, .. } => format!(
            "path closed: {} (round trip {} ms, {} packets lost of {} sent)",
            show(remote_addr),
            last_stats.rtt.as_millis(),
            last_stats.lost_packets,
            last_stats.udp_tx.datagrams
        ),
        _ => return None,
    })
}

fn show(addr: &TransportAddr) -> String {
    match addr {
        TransportAddr::Ip(ip) => format!("direct {ip}"),
        TransportAddr::Relay(url) => format!("relay {url}"),
        other => format!("{other:?}"),
    }
}

fn summary(net: &NetSummary) -> String {
    let udp = match net.udp {
        Some(true) => "UDP gets out",
        Some(false) => "UDP DOES NOT get out",
        None => "not known yet whether UDP gets out",
    };
    format!("{udp}; public addresses: {}", list(&net.exits))
}

fn list<T: ToString>(items: impl IntoIterator<Item = T>) -> String {
    let all: Vec<String> = items.into_iter().map(|i| i.to_string()).collect();
    if all.is_empty() { "(none)".into() } else { all.join(", ") }
}

/// The last thing written of each kind, to write only what changes.
#[derive(Default)]
struct Seen {
    ours: String,
    theirs: String,
    net: String,
    exits: String,
    asked: BTreeMap<String, String>,
    answered: BTreeSet<SocketAddr>,
    rounds: u64,
    addresses: (String, String),
}

impl Seen {
    fn round(&mut self, round: &Round, log: &mut Log) {
        self.rounds += 1;
        let addresses = (round.ours.clone(), round.theirs.clone());
        if self.addresses != addresses {
            log.say(format!("try {} for a direct path", self.rounds));
            log.say(format!("  addresses of this computer: {}", round.ours));
            log.say(format!("  addresses tried of the other: {}", round.theirs));
            for line in ways_out(&round.theirs) {
                log.say(line);
            }
            self.addresses = addresses;
        } else {
            log.say(format!("try {} for a direct path, same addresses", self.rounds));
        }
    }

    /// An address this side tried because the other asked it to. The library
    /// does not say for whom, if several receive at once.
    fn answered(&mut self, to: SocketAddr, log: &mut Log) {
        if self.answered.len() < 100 && self.answered.insert(to) {
            log.say(format!("tried from here, as a receiver asked: {to}"));
            for line in ways_out(&to.to_string()) {
                log.say(line);
            }
        }
    }

    async fn look(&mut self, endpoint: &Endpoint, conn: &Connection, mine: &watch::Receiver<NetSummary>, log: &mut Log) {
        let addr = endpoint.addr();
        let ours = format!("{}; relay {}", list(addr.ip_addrs()), list(addr.relay_urls()));
        if self.ours != ours {
            log.say(format!("this computer can be reached at: {ours}"));
            self.ours = ours;
        }
        if let Some(info) = endpoint.remote_info(conn.remote_id()).await {
            let known: BTreeSet<String> = info.addrs().map(|a| show(a.addr())).collect();
            let theirs = list(known);
            if self.theirs != theirs {
                log.say(format!("known addresses of the other: {theirs}"));
                self.theirs = theirs;
            }
        }
        if let Some(r) = endpoint.net_report().get() {
            let net = format!(
                "UDP out: IPv4 {}, IPv6 {}; public address {}; the router changes it for each destination: {}; login page in the way: {}",
                yes(Some(r.udp_v4)),
                yes(Some(r.udp_v6)),
                list(r.global_v4.map(|a| a.to_string()).into_iter().chain(r.global_v6.map(|a| a.to_string()))),
                yes(r.mapping_varies_by_dest_ipv4),
                yes(r.captive_portal),
            );
            if self.net != net {
                log.say(format!("this network: {net}"));
                self.net = net;
            }
        }
        let mine = mine.borrow().clone();
        for (who, saw) in &mine.asked {
            let saw = if saw.is_empty() { "NO ANSWER".to_string() } else { list(saw) };
            if self.asked.get(who) != Some(&saw) {
                log.say(format!("asked {who} which address it sees: {saw}"));
                self.asked.insert(who.clone(), saw);
            }
        }
        let mut exits = list(&mine.exits);
        if !mine.remembered.is_empty() {
            exits.push_str(&format!(" (known from another time: {})", list(&mine.remembered)));
        }
        if self.exits != exits {
            log.say(format!("this network goes out to the Internet by: {exits}"));
            self.exits = exits;
        }
    }
}

fn yes(what: Option<bool>) -> &'static str {
    match what {
        Some(true) => "yes",
        Some(false) => "no",
        None => "not known",
    }
}

/// For each address tried, which of this computer's own addresses the
/// system would send from: it shows a VPN or another network card in the way.
/// Nothing is sent to find out.
fn ways_out(theirs: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for word in theirs.split([' ', ',', '{', '}']) {
        let Ok(to) = word.parse::<SocketAddr>() else { continue };
        let any: SocketAddr = if to.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
        let from = UdpSocket::bind(any).and_then(|s| {
            s.connect(to)?;
            s.local_addr()
        });
        lines.push(match from {
            Ok(from) => format!("  to {to}, the system sends from {}", from.ip()),
            Err(e) => format!("  to {to}, the system has no way: {e}"),
        });
    }
    lines
}

/// What the system says of its network cards, and of what its firewall does
/// with Carrick. Needs no administrator rights.
fn system_network() -> String {
    let text = run_limited(system_command(), SYSTEM_LIMIT).unwrap_or_else(|e| format!("(the system did not say: {e})"));
    format!("\n---- the network of this computer, as the system tells it ----\n{}\n---- end ----\n", text.trim())
}

#[cfg(windows)]
fn system_command() -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // The firewall rules of the folder this program runs from.
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
function Show($title, $what) { "$title"; ($what | Out-String -Width 200).Trim(); '' }
Show 'Network cards in use:' (Get-NetAdapter | Where-Object Status -eq 'Up' | Format-Table Name, InterfaceDescription, LinkSpeed -AutoSize)
Show 'Addresses:' (Get-NetIPAddress -AddressState Preferred | Where-Object { $_.IPAddress -notin '127.0.0.1', '::1' } | Format-Table InterfaceAlias, IPAddress, PrefixLength -AutoSize)
Show 'Default ways out:' (Get-NetRoute | Where-Object DestinationPrefix -in '0.0.0.0/0', '::/0' | Format-Table InterfaceAlias, NextHop, RouteMetric, InterfaceMetric -AutoSize)
Show 'Kind of network:' (Get-NetConnectionProfile | Format-Table InterfaceAlias, NetworkCategory -AutoSize)
Show 'Windows Firewall, with company policy:' (Get-NetFirewallProfile -PolicyStore ActiveStore | Format-Table Name, Enabled, DefaultInboundAction, DefaultOutboundAction, AllowInboundRules, AllowLocalFirewallRules -AutoSize)
$dir = $env:CARRICK_REPORT_DIR
$rules = foreach ($f in Get-NetFirewallApplicationFilter -PolicyStore ActiveStore) {
    $p = [Environment]::ExpandEnvironmentVariables($f.Program)
    if ($p -ieq "$dir\carrick.exe" -or $p -ieq "$dir\carrick-gui.exe") {
        $r = $f | Get-NetFirewallRule
        [pscustomobject]@{ Program = Split-Path -Leaf $p; Direction = $r.Direction; Action = $r.Action; Enabled = $r.Enabled; Networks = $r.Profile; From = $r.PolicyStoreSourceType }
    }
}
if ($rules) { Show 'Firewall rules for this Carrick:' ($rules | Format-Table -AutoSize) } else { 'Firewall rules for this Carrick: NONE' }
Show 'Other firewalls registered:' (Get-CimInstance -Namespace root/SecurityCenter2 -ClassName FirewallProduct | Format-Table displayName)
"#;
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let mut command = std::process::Command::new(format!(r"{system}\System32\WindowsPowerShell\v1.0\powershell.exe"));
    command.args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT]).creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from)) {
        command.env("CARRICK_REPORT_DIR", dir);
    }
    command
}

#[cfg(not(windows))]
fn system_command() -> std::process::Command {
    let mut command = std::process::Command::new("sh");
    command.args([
        "-c",
        "echo 'Network cards:'; ip -brief address 2>&1; echo; echo 'Default ways out:'; ip route show default 2>&1; ip -6 route show default 2>&1",
    ]);
    command
}

/// Runs a program and returns what it printed; it is ended at the limit.
fn run_limited(mut command: std::process::Command, limit: Duration) -> std::io::Result<String> {
    use std::{io::Read, process::Stdio};
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let mut out = child.stdout.take().expect("piped");
    // Read apart, so a program that prints a lot does not wait for us.
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).replace('\r', "")
    });
    let until = Instant::now() + limit;
    while child.try_wait()?.is_none() {
        if Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other("it took too long"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(reader.join().unwrap_or_default())
}

/// Seconds since the Unix epoch as `2026-12-21 18:34:55`.
fn utc(secs: u64) -> String {
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    // Days to a date, by Howard Hinnant's algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}", rest / 3_600, rest % 3_600 / 60, rest % 60)
}

/// Puts several reports together in one file, to hand over.
pub fn save_together(reports: &[PathBuf], to: &Path) -> Result<()> {
    let mut all = String::new();
    for path in reports {
        // One of them may be gone: only the last ones are kept.
        if let Ok(text) = std::fs::read_to_string(path) {
            if !all.is_empty() {
                all.push_str("\n\n################################################################\n\n");
            }
            all.push_str(&text);
        }
    }
    anyhow::ensure!(!all.is_empty(), "the report is no longer on this computer");
    std::fs::write(to, all).with_context(|| format!("write {}", to.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_until_someone_turns_it_on() {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home::at(tmp.path()).unwrap();
        assert!(!enabled(&home));
        set_enabled(&home, true).unwrap();
        assert!(enabled(&home));
        set_enabled(&home, false).unwrap();
        assert!(!enabled(&home));
    }

    #[test]
    fn only_the_last_ones_are_kept_and_nothing_else_is_touched() {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home::at(tmp.path()).unwrap();
        let reports = Reports::new(&home);
        let dir = folder(&home);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mine.txt"), "x").unwrap();
        for n in 0..KEPT + 3 {
            let remote = iroh::SecretKey::from_bytes(&[n as u8 + 1; 32]).public();
            let (path, new) = reports.file(remote).unwrap();
            assert!(new);
            std::fs::write(&path, "report").unwrap();
            assert!(!reports.file(remote).unwrap().1, "connecting again adds to the same file");
        }
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names.iter().filter(|n| n.starts_with("relay-report-")).count(), KEPT);
        assert!(names.contains(&"mine.txt".to_string()));
    }

    #[test]
    fn a_report_stops_growing_and_a_deleted_one_stays_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("r.txt");
        append(&path, "x");
        assert!(!path.exists());
        std::fs::write(&path, vec![b'x'; MOST_BYTES as usize]).unwrap();
        append(&path, "more");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), MOST_BYTES);
    }

    #[test]
    fn dates_are_right() {
        assert_eq!(utc(0), "1970-01-01 00:00:00");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(utc(1_798_761_599), "2026-12-31 23:59:59");
    }

    #[test]
    fn the_way_out_to_an_address_is_told() {
        let lines = ways_out("{127.0.0.1:9, not-an-address}");
        assert_eq!(lines, ["  to 127.0.0.1:9, the system sends from 127.0.0.1"]);
    }

    #[test]
    fn several_reports_go_in_one_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b, gone, to) = (tmp.path().join("a"), tmp.path().join("b"), tmp.path().join("c"), tmp.path().join("to"));
        std::fs::write(&a, "first").unwrap();
        std::fs::write(&b, "second").unwrap();
        save_together(&[a, gone.clone(), b], &to).unwrap();
        let text = std::fs::read_to_string(&to).unwrap();
        assert!(text.starts_with("first") && text.ends_with("second"));
        assert!(save_together(&[gone], &to).is_err());
    }
}
