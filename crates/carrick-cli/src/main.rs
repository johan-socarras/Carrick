//! `carrick`: send files from one computer to another, wherever they are.

use std::{
    io::IsTerminal,
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use console::style;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, Layer};
use indicatif::{HumanBytes, ProgressBar, ProgressDrawTarget, ProgressStyle};
use carrick_core::{
    approval::{Approvals, Request},
    choices::{Choices, Expiry},
    date,
    events::{self, Event, EventRx, Route},
    identity,
    lock::{self, Lock, Password, Refused, Remember, Status, Unlocked},
    home::{Existing, Home, Record, Role, State},
    net::{self, NetOptions, RelayChoice},
    recv::{self, ReceiveOptions, ReceiveOutcome},
    report,
    send::{self, SendOptions, SendOutcome},
    system::{self, Awake},
    CancellationToken, VERSION,
};
#[cfg(not(feature = "store"))]
use carrick_core::update;

/// What `--version` says. The copy of the Microsoft Store does not point at GitHub.
#[cfg(not(feature = "store"))]
const WHERE: &str = "\nhttps://github.com/johan-socarras/Carrick";
#[cfg(feature = "store")]
const WHERE: &str = "\nFrom the Microsoft Store.";

fn long_version() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| format!("{VERSION}\nCopyright (c) 2026 Johan Socarras. Licensed under the MIT licence or the Apache License 2.0, at your option.{WHERE}"))
}

/// Send files from one computer to another, wherever they are.
///
/// Direct when the network allows it, encrypted end to end, verified piece by
/// piece, and it carries on by itself after a dropped connection.
#[derive(Parser, Debug)]
#[command(
    name = "carrick",
    version = VERSION,
    long_version = long_version(),
    about,
    max_term_width = 100
)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    /// Relay to use: `default`, `disabled`, or the URL of your own relay.
    #[arg(long, global = true, env = "CARRICK_RELAY", value_name = "RELAY")]
    relay: Option<String>,

    /// A PEM file with extra certificate authorities to trust for the relay,
    /// when your own relay has a certificate from a private authority.
    #[arg(long, global = true, env = "CARRICK_RELAY_CA", value_name = "PEM")]
    relay_ca: Option<PathBuf>,

    /// Listen on this UDP port instead of a random one. Open (forward) it on
    /// your router once, and the other side can connect directly even when
    /// its own network is strict. `auto` is a random one, even if a port was
    /// chosen in the window's Settings.
    #[arg(long, global = true, env = "CARRICK_PORT", value_name = "PORT", value_parser = |s: &str| net::check_port(s).map_err(|e| format!("{e:#}")))]
    port: Option<String>,

    /// Do not ask the router to open the port (UPnP, NAT-PMP, PCP). On some
    /// networks the copy then goes through the relay, and much more slowly.
    #[arg(long, global = true, env = "CARRICK_NO_UPNP", value_parser = clap::builder::BoolishValueParser::new())]
    no_upnp: bool,

    /// The address this computer is reached at from outside, usually the
    /// router's public IP (`203.0.113.7`, or `203.0.113.7:43217` when the
    /// router forwards another port). It goes into the ticket and is told to
    /// the other side. Several can be given, separated by commas.
    #[arg(long, global = true, env = "CARRICK_PUBLIC_ADDR", value_name = "IP[:PORT]")]
    public_addr: Option<String>,

    /// Worker threads to use. Kept low by default so a long transfer does not
    /// take over the computer.
    #[arg(long, global = true, env = "CARRICK_THREADS", value_name = "N")]
    threads: Option<usize>,

    /// Go on although the date of this computer is wrong. Without it, Carrick
    /// asks, or only says so if nobody is at the terminal.
    #[arg(long, global = true, env = "CARRICK_IGNORE_DATE", value_parser = clap::builder::BoolishValueParser::new())]
    ignore_date: bool,

    /// Print plain lines instead of a progress bar.
    #[arg(long, global = true)]
    plain: bool,

    /// Do not show a system notification when a transfer ends. The variable
    /// takes 1, true, yes or on (and 0, false, no or off).
    #[arg(long, global = true, env = "CARRICK_NO_NOTIFY", value_parser = clap::builder::BoolishValueParser::new())]
    no_notify: bool,

    /// Say more about what is happening (-v, -vv).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Offer files or folders and print the code to receive them.
    Send {
        /// Files and folders to send.
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
        /// Give a long ticket instead of a four-word code. A ticket needs no
        /// rendezvous server, so it also works on a network without Internet.
        #[arg(long)]
        ticket: bool,
        /// Stop once this many receivers have everything. By default the
        /// transfer stays on offer until you stop it.
        #[arg(long, value_name = "N")]
        receivers: Option<u32>,
        /// Do not say who sends: the other computer gets the word Anonymous
        /// instead of this one's name, and its Carrick writes down neither the
        /// name nor the IP address. The copy still goes directly when it can.
        /// Not with --ticket, which carries this computer's addresses.
        #[arg(long, conflicts_with = "ticket")]
        anonymous: bool,
        /// When it stops being offered by itself: `never`, `1h`, `24h` or
        /// `first-copy` (once someone has everything). A copy that had
        /// started finishes. By default, what the window's Settings say, or
        /// never.
        #[arg(long, value_name = "WHEN", value_parser = |s: &str| Expiry::parse(s).ok_or("never, 1h, 24h or first-copy"))]
        expires: Option<Expiry>,
        /// Ask here before anyone receives: whoever has the code gets nothing,
        /// not even the list of files, until you say yes. On already if the
        /// window's Settings say so. With nobody at the terminal, everyone is
        /// refused.
        #[arg(long)]
        approve: bool,
    },
    /// Receive what someone is sending.
    #[command(visible_alias = "recv")]
    Receive {
        /// The four-word code (with dashes or spaces) or the ticket.
        #[arg(required = true, value_name = "CODE")]
        key: Vec<String>,
        /// Folder to put the files in. Defaults to the current folder.
        #[arg(short, long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Replace files in the destination that differ from the incoming ones.
        /// Without --overwrite, --skip-existing or --keep-both, Carrick asks
        /// when it finds them, or keeps both if nobody is at the terminal.
        #[arg(long, group = "existing")]
        overwrite: bool,
        /// Leave files in the destination that differ from the incoming
        /// ones as they are, and do not fetch those.
        #[arg(long, group = "existing")]
        skip_existing: bool,
        /// Keep both: the incoming file is saved beside the old one.
        #[arg(long, group = "existing")]
        keep_both: bool,
        /// After finishing, keep passing pieces to other receivers of the
        /// same transfer until you stop it.
        #[arg(long)]
        seed: bool,
    },
    /// Continue every transfer that did not finish on this computer.
    Resume,
    /// Show the transfers this computer knows about.
    #[command(visible_alias = "ls")]
    List,
    /// Add files or folders to a send that is stopped (interrupted, or
    /// paused). It is offered with them on `carrick resume`, under the same
    /// code; whoever already has the rest gets only the new ones. A send that
    /// runs takes more from the window's Add files button.
    Add {
        /// Identifier shown by `carrick list`.
        id: String,
        /// Files and folders to add.
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
    },
    /// Forget a transfer. Received pieces that were not yet complete are deleted.
    Cancel {
        /// Identifier shown by `carrick list`.
        id: String,
    },
    /// Run `carrick resume` by itself when you sign in, so a transfer
    /// survives a reboot: `on`, `off` or `status`.
    Autostart {
        #[arg(value_enum, default_value = "status")]
        action: AutostartAction,
    },
    /// Look for a newer Carrick on GitHub and install it (`now`), only look
    /// (`check`), go back to the version before the last update (`back`), or
    /// turn the window's looking for new versions `on` or `off`. The window
    /// only says when there is one; it installs nothing until you choose.
    #[cfg(not(feature = "store"))]
    Update {
        #[arg(value_enum, default_value = "now")]
        action: UpdateAction,
    },
    /// Ask for a password, or Windows Hello, before sending or receiving on
    /// this computer: `on`, `off`, `status`, or `reset` if you forgot the
    /// password (on Linux, `sudo carrick lock reset`). It is the same lock
    /// for the window and for every copy of Carrick you use. It stops whoever
    /// sits down at this computer, not someone who knows it well: with your
    /// session open they could use another copy of Carrick.
    Lock {
        #[arg(value_enum, default_value = "status")]
        action: LockAction,
        /// With `on`: Windows Hello instead of a password.
        #[arg(long)]
        hello: bool,
    },
    /// Keep a report on this computer when a copy goes through a relay, to
    /// find out why: `on`, `off` or `status`. Off unless you turn it on. It
    /// holds network addresses and the names of both computers, never the
    /// code or anything about your files, and Carrick sends it to nobody.
    Reports {
        #[arg(value_enum, default_value = "status")]
        action: AutostartAction,
    },
}

#[cfg(not(feature = "store"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum UpdateAction {
    Now,
    Check,
    Back,
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum LockAction {
    On,
    Off,
    Status,
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum AutostartAction {
    On,
    Off,
    Status,
}

/// The progress bar is drawn with the terminal's own cursor commands, which
/// the Windows console only understands when told to. Returns false when
/// standard error is a console that refuses (older than Windows 10): the bar
/// would then print its commands as text, so plain lines are used instead.
#[cfg(windows)]
fn understand_cursor_commands() -> bool {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, CONSOLE_MODE, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    let mut stderr_ok = true;
    for which in [STD_ERROR_HANDLE, STD_OUTPUT_HANDLE] {
        // SAFETY: plain calls on the process's own standard handles; a handle
        // that is not a console makes GetConsoleMode fail, and it is left alone.
        unsafe {
            let handle = GetStdHandle(which);
            let mut mode: CONSOLE_MODE = 0;
            if GetConsoleMode(handle, &mut mode) != 0 {
                let ok = SetConsoleMode(handle, mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0;
                if which == STD_ERROR_HANDLE {
                    stderr_ok = ok;
                }
            }
        }
    }
    stderr_ok
}

fn main() {
    #[cfg(windows)]
    let cursor_commands = understand_cursor_commands();
    #[cfg(not(windows))]
    let cursor_commands = true;
    let cli = Cli::parse();
    let threads = cli
        .threads
        .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(4))
        .max(2);
    // The blob store builds its own runtime; this keeps it small too.
    if std::env::var_os("TOKIO_WORKER_THREADS").is_none() {
        std::env::set_var("TOKIO_WORKER_THREADS", threads.to_string());
    }
    // Resumed transfers read their network options from the environment.
    if let Some(ca) = &cli.relay_ca {
        std::env::set_var("CARRICK_RELAY_CA", ca);
    }
    if let Some(port) = &cli.port {
        std::env::set_var("CARRICK_PORT", port);
    }
    if cli.no_upnp {
        std::env::set_var("CARRICK_NO_UPNP", "1");
    }
    if let Some(addrs) = &cli.public_addr {
        std::env::set_var("CARRICK_PUBLIC_ADDR", addrs);
    }
    let shown = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| log_filter(cli.verbose).into());
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr).with_filter(shown))
        // So that relay reports, when wanted, can say which addresses were tried.
        .with(report::listen())
        .init();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()
        .expect("start runtime");
    let code = match runtime.block_on(run(cli, cursor_commands)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{} {e:#}", style("error:").red().bold());
            1
        }
    };
    // Do not wait for background tasks of the network stack.
    runtime.shutdown_timeout(Duration::from_secs(2));
    std::process::exit(code);
}

async fn run(cli: Cli, cursor_commands: bool) -> Result<i32> {
    #[cfg(unix)]
    if matches!(cli.command, Command::Lock { action: LockAction::Reset, .. }) {
        // First of all, while it is still root: after this it is the user.
        let who = identity::from_sudo()?;
        return reset_lock(&Lock::of_user()?, who);
    }
    let home = Home::open()?;
    let mut net = NetOptions::from_env(&home)?;
    if let Some(relay) = &cli.relay {
        net.relay = RelayChoice::parse(relay)?;
    }
    let plain = cli.plain || !cursor_commands || !std::io::stderr().is_terminal();
    let notify = !cli.no_notify;
    if cli.ignore_date {
        date::ignore();
    }
    match cli.command {
        Command::Send { paths, ticket, receivers, anonymous, expires, approve } => {
            let unlocked = unlock(&home)?;
            let choices = Choices::read(&home);
            let expires = expires.unwrap_or(choices.expires);
            let approvals = (approve || choices.approve).then(approvals);
            let _awake = Awake::hold();
            let stop = stop_on_ctrl_c();
            let (tx, rx) = events::channel();
            let ui = tokio::spawn(show_labelled(rx, plain, notify, String::new(), None, approvals.clone(), stop_if_asked(&stop)));
            let outcome = send::send(&home, SendOptions { paths, ticket, receivers, net, turn: None, adds: None, anonymous, expires, approvals, unlocked }, tx, stop).await;
            ui.await.ok();
            finish_send(outcome, notify)
        }
        Command::Receive { key, out, overwrite, skip_existing, keep_both, seed } => {
            let unlocked = unlock(&home)?;
            let _awake = Awake::hold();
            let stop = stop_on_ctrl_c();
            let (tx, rx) = events::channel();
            let existing = if overwrite {
                Existing::Replace
            } else if skip_existing {
                Existing::Skip
            } else if keep_both || !std::io::stdin().is_terminal() {
                Existing::KeepBoth
            } else {
                Existing::Ask
            };
            let (ask, answers) = if existing == Existing::Ask {
                let (tx, rx) = recv::answers();
                (Some(tx), Some(rx))
            } else {
                (None, None)
            };
            let ui = tokio::spawn(show_labelled(rx, plain, notify, String::new(), ask, None, stop_if_asked(&stop)));
            let dest = match out {
                Some(dir) => dir,
                None => std::env::current_dir().context("no current folder")?,
            };
            let opts = ReceiveOptions { key: key.join(" "), dest, existing, answers, seed, net, unlocked };
            let outcome = recv::receive(&home, opts, tx, stop).await;
            ui.await.ok();
            finish_receive(outcome, notify)
        }
        Command::Resume => resume(&home, plain, notify).await,
        Command::List => {
            list(&home)?;
            Ok(0)
        }
        Command::Add { id, paths } => {
            let unlocked = unlock(&home)?;
            let (tx, mut rx) = carrick_core::events::channel();
            let shown = tokio::spawn(async move {
                while let Some(event) = rx.recv().await {
                    match event {
                        Event::Grew { added, files, total } => println!(
                            "Added {added} item(s): {files} file(s), {} in all. `carrick resume` offers it with them, under the same code.",
                            HumanBytes(total)
                        ),
                        Event::AddFailed { reason } => eprintln!("Not added: {reason}"),
                        _ => {}
                    }
                }
            });
            let result = send::add_to_stopped(&home, &id, paths, tx, unlocked).await;
            let _ = shown.await;
            result?;
            Ok(0)
        }
        Command::Cancel { id } => {
            cancel(&home, &id)?;
            Ok(0)
        }
        Command::Autostart { action } => {
            match action {
                AutostartAction::On => {
                    let command = system::autostart::enable()?;
                    println!("On. When you sign in, this will run: {command}");
                }
                AutostartAction::Off => {
                    system::autostart::disable()?;
                    println!("Off. After a reboot, run `carrick resume` yourself.");
                }
                AutostartAction::Status => match system::autostart::status()? {
                    Some(command) => println!("On: {command}"),
                    None => println!("Off. `carrick autostart on` makes transfers survive a reboot."),
                },
            }
            Ok(0)
        }
        #[cfg(not(feature = "store"))]
        Command::Update { action } => update_command(&home, action).await,
        Command::Lock { action, hello } => lock_command(&home, action, hello),
        Command::Reports { action } => reports_command(&home, action),
    }
}

/// Whoever answers at this terminal who may receive; nobody, if nobody is.
fn approvals() -> Approvals {
    if std::io::stdin().is_terminal() {
        Approvals::asking()
    } else {
        Approvals::unattended()
    }
}

const HOW_TO_RESET: &str = if cfg!(windows) { "carrick lock reset" } else { "sudo carrick lock reset" };

fn ask_password(what: &str) -> Result<Password> {
    let term = console::Term::stderr();
    if !std::io::stdin().is_terminal() || !term.is_term() {
        bail!("Carrick is locked on this computer, and there is nobody at the terminal to unlock it");
    }
    eprint!("{what}: ");
    Ok(Password::new(term.read_secure_line().context("read the password")?))
}

/// Asks for whatever unlocks Carrick on this computer, if it is locked.
fn unlock(home: &Home) -> Result<Unlocked> {
    let lock = Lock::of(home);
    let config = match lock.status() {
        Status::Off => return lock.pass_if_off().context("the lock was turned on just now; try again"),
        Status::Broken => bail!("Carrick is locked, and its lock file is gone or damaged. Set a password again: {HOW_TO_RESET}"),
        Status::On(config) => config,
    };
    if config.method == lock::Method::Hello {
        eprintln!("Carrick is locked: Windows is asking whether it is you.");
        let who = identity::hello("Carrick wants to make sure it is you").context("not unlocked")?;
        return Ok(lock.try_identity(who)?);
    }
    if let Some(seconds) = lock.wait() {
        bail!("too many wrong passwords: wait {seconds} s");
    }
    loop {
        match lock.try_password(&ask_password("Password of Carrick")?) {
            Ok(unlocked) => return Ok(unlocked),
            Err(e @ Refused::Wrong { .. }) => eprintln!("{e}. If you forgot it: {HOW_TO_RESET}"),
            Err(e) => bail!("{e}"),
        }
    }
}

fn new_password() -> Result<Password> {
    let password = ask_password(&format!("New password ({} characters or more)", lock::SHORTEST))?;
    lock::check_password(&password)?;
    if *ask_password("Again")? != *password {
        bail!("they are not the same; nothing was changed");
    }
    Ok(password)
}

fn reset_lock(lock: &Lock, who: identity::Identity) -> Result<i32> {
    lock.reset(who, &new_password()?)?;
    println!("Done: Carrick is locked with the new password. Transfers and history are as they were.");
    Ok(0)
}

fn lock_command(home: &Home, action: LockAction, hello: bool) -> Result<i32> {
    let lock = Lock::of(home);
    match action {
        LockAction::Status => {}
        LockAction::On => {
            let by = unlock(home)?;
            let remember = match lock.status() {
                Status::On(config) => config.remember,
                _ => Remember::Five,
            };
            if hello {
                lock.set_hello(&by, identity::hello("Carrick will ask for this before sending or receiving")?, remember)?;
            } else {
                lock.set_password(&by, &new_password()?, remember)?;
            }
        }
        LockAction::Off => {
            let by = unlock(home)?;
            lock.turn_off(&by)?;
        }
        LockAction::Reset => {
            eprintln!("Windows is asking who you are.");
            return reset_lock(&lock, identity::prove()?);
        }
    }
    match lock.status() {
        Status::Off => println!("Off: nothing is asked before sending or receiving. `carrick lock on` asks for a password."),
        Status::On(config) => println!(
            "On: {} is asked for before sending, receiving or adding files, here and in the window. What already runs, and `carrick resume`, go on without it.",
            if config.method == lock::Method::Hello { "Windows Hello" } else { "the password" }
        ),
        Status::Broken => println!("Locked, and its file is gone or damaged. Set a password again: {HOW_TO_RESET}"),
    }
    Ok(0)
}

fn reports_command(home: &Home, action: AutostartAction) -> Result<i32> {
    match action {
        AutostartAction::On => report::set_enabled(home, true)?,
        AutostartAction::Off => report::set_enabled(home, false)?,
        AutostartAction::Status => {}
    }
    if report::enabled(home) {
        println!("On: a copy that starts from now on and goes through a relay leaves a report of why.");
        println!("It holds network addresses and the names of both computers. It stays on this computer: Carrick sends it to nobody.");
    } else {
        println!("Off: no reports are written. `carrick reports on` turns them on.");
    }
    println!("They go in {} (the last {} are kept).", report::folder(home).display(), report::KEPT);
    Ok(0)
}

#[cfg(not(feature = "store"))]
async fn update_command(home: &Home, action: UpdateAction) -> Result<i32> {
    match action {
        UpdateAction::On => {
            update::set_enabled(home, true)?;
            println!("On: the window looks for a new version when it opens and once a day, and says so. It installs nothing until you choose Update now.");
            return Ok(0);
        }
        UpdateAction::Off => {
            update::set_enabled(home, false)?;
            println!("Off: the window will not look for new versions. `carrick update check` still looks, and `carrick update` updates.");
            return Ok(0);
        }
        UpdateAction::Back => {
            let Some(previous) = update::previous(home) else {
                println!("No earlier version is kept on this computer: it is kept when Carrick updates.");
                return Ok(0);
            };
            if !update::can_install() {
                println!("This copy cannot install by itself; Carrick {} is at {}.", previous.version, previous.installer.display());
                return Ok(0);
            }
            if update::transfers_running(home) {
                bail!("a transfer is running on this computer; go back when it ends, or stop it first (it can be resumed)");
            }
            // An earlier version may not know the lock.
            let _by = unlock(home)?;
            let version = update::go_back(home, false)?;
            println!("Installing Carrick {version} in the background. It is ready in a few seconds.");
            return Ok(0);
        }
        UpdateAction::Check | UpdateAction::Now => {}
    }
    let Some(release) = update::check().await? else {
        println!("Carrick {} is the newest version.", update::current());
        return Ok(0);
    };
    println!("Carrick {} is out (this is {}): {}", release.version, update::current(), release.page);
    if action == UpdateAction::Check {
        return Ok(0);
    }
    if !update::can_install() {
        println!("This copy cannot update itself; install the new version from the page above.");
        return Ok(0);
    }
    if update::transfers_running(home) {
        bail!("a transfer is running on this computer; update when it ends, or stop it first (it can be resumed)");
    }
    println!("Downloading and checking its signature…");
    let installer = update::download(&release, &update::download_dir(home)).await?;
    match update::keep_previous(home).await {
        Ok(kept) => println!("Keeping Carrick {}: `carrick update back` goes back to it.", kept.version),
        Err(e) => println!("Going back to this version will not be possible: {e:#}"),
    }
    update::install(&installer, false)?;
    println!("Installing Carrick {} in the background. It is ready in a few seconds.", release.version);
    Ok(0)
}

/// First Ctrl+C asks the transfer to stop cleanly; a second one exits.
fn stop_on_ctrl_c() -> CancellationToken {
    let token = CancellationToken::new();
    let for_task = token.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            for_task.cancel();
        }
        if tokio::signal::ctrl_c().await.is_ok() {
            std::process::exit(130);
        }
    });
    token
}

/// Shows a notification if they are wanted, and passes errors through.
fn told<T>(outcome: Result<T>, notify: bool, what: &str) -> Result<T> {
    if let (Err(e), true) = (&outcome, notify) {
        system::notify(&format!("Carrick: {what} failed"), &format!("{e:#}"));
    }
    outcome
}

fn finish_send(outcome: Result<SendOutcome>, notify: bool) -> Result<i32> {
    match told(outcome, notify, "sending")? {
        SendOutcome::Completed { receivers } => {
            eprintln!("{} {receivers} receiver(s) have everything.", style("Done:").green().bold());
            Ok(0)
        }
        SendOutcome::Stopped { receivers } => {
            let so_far = if receivers == 0 {
                "Stopped before anyone had everything.".to_string()
            } else {
                format!("Stopped with {receivers} receiver(s) finished, fewer than --receivers asked for.")
            };
            eprintln!("{so_far} The transfer is kept: `carrick resume` offers it again.");
            Ok(130)
        }
        SendOutcome::Expired => {
            eprintln!("Expired: nobody had received everything, and it can no longer be received. Send the files again for a new code.");
            Ok(1)
        }
    }
}

fn finish_receive(outcome: Result<ReceiveOutcome>, notify: bool) -> Result<i32> {
    match told(outcome, notify, "receiving")? {
        ReceiveOutcome::Completed { files, bytes, dest, kept_aside } => {
            if notify {
                system::notify(
                    "Carrick: transfer received",
                    &format!("{files} file(s), {}, saved in {}", HumanBytes(bytes), dest.display()),
                );
            }
            eprintln!(
                "{} {files} file(s), {}, saved in {}",
                style("Done:").green().bold(),
                HumanBytes(bytes),
                dest.display()
            );
            if !kept_aside.is_empty() {
                eprintln!(
                    "{} file(s) already existed with different content; the incoming ones were saved as:",
                    kept_aside.len()
                );
                for (_, path) in kept_aside.iter().take(20) {
                    eprintln!("  {}", path.display());
                }
                if kept_aside.len() > 20 {
                    eprintln!("  … and {} more", kept_aside.len() - 20);
                }
            }
            Ok(0)
        }
        ReceiveOutcome::Stopped => {
            eprintln!("Stopped. What arrived is kept: `carrick resume` continues from there.");
            Ok(130)
        }
    }
}

async fn resume(home: &Home, plain: bool, notify: bool) -> Result<i32> {
    send::end_expired(home);
    let (elsewhere, active): (Vec<Record>, Vec<Record>) = home
        .list()?
        .into_iter()
        .filter(|r| r.state == State::Active)
        .partition(|r| home.is_running(&r.id));
    for record in &elsewhere {
        eprintln!("[{}] already running in another Carrick on this computer; left there.", record.id);
    }
    if active.is_empty() {
        if elsewhere.is_empty() {
            eprintln!("Nothing to resume.");
        }
        return Ok(0);
    }
    let _awake = Awake::hold();
    let stop = stop_on_ctrl_c();
    let mut tasks = tokio::task::JoinSet::new();
    // With several transfers at once the bars would fight; use plain lines.
    let alone = active.len() == 1;
    let plain = plain || !alone;
    for record in active {
        let home = home.clone();
        let stop = stop.clone();
        let label = format!("[{}] ", record.id);
        // Several at once would all ask at the same terminal.
        let asked = if alone { stop_if_asked(&stop) } else { None };
        tasks.spawn(async move {
            let (tx, rx) = events::channel();
            let answers = (alone && record.approve).then(approvals);
            let ui = tokio::spawn(show_labelled(rx, plain, notify, label.clone(), None, answers.clone(), asked));
            let code = match record.role {
                Role::Send => finish_send(send::resume_send(&home, record, None, None, answers, tx, stop).await, notify),
                Role::Receive => finish_receive(recv::resume_receive(&home, record, None, tx, stop).await, notify),
            };
            ui.await.ok();
            match code {
                Ok(code) => code,
                Err(e) => {
                    eprintln!("{label}{} {e:#}", style("error:").red().bold());
                    1
                }
            }
        });
    }
    let mut worst = 0;
    while let Some(res) = tasks.join_next().await {
        worst = worst.max(res.unwrap_or(1));
    }
    Ok(worst)
}

fn list(home: &Home) -> Result<()> {
    let records = home.list()?;
    if records.is_empty() {
        println!("No transfers yet.");
        return Ok(());
    }
    for r in records {
        let role = match r.role {
            Role::Send => "send   ",
            Role::Receive => "receive",
        };
        let state = match r.state {
            State::Active if home.is_running(&r.id) => style("running  ").cyan(),
            State::Active => style("active   ").yellow(),
            State::Done => style("done     ").green(),
            State::Cancelled => style("cancelled").dim(),
        };
        let place = match r.role {
            Role::Send => r.code.clone().unwrap_or_else(|| "(ticket)".to_string()),
            Role::Receive => r.dest.as_ref().map(|d| d.display().to_string()).unwrap_or_default(),
        };
        println!(
            "{:<17} {role} {state} {:>10}  {}  {}",
            r.id,
            HumanBytes(r.total_bytes).to_string(),
            if r.name.is_empty() { "(not listed yet)" } else { &r.name },
            place
        );
    }
    Ok(())
}

fn cancel(home: &Home, id: &str) -> Result<()> {
    if !home.forget(id)? {
        bail!("no transfer called `{id}`; `carrick list` shows them");
    }
    println!("Forgot transfer {id}.");
    Ok(())
}

/// What stops the transfer when the person answers that it should not go on;
/// `None` when nobody is at the terminal to answer.
fn stop_if_asked(stop: &CancellationToken) -> Option<CancellationToken> {
    std::io::stdin().is_terminal().then(|| stop.clone())
}

/// The terminal, as the progress bar sees it.
///
/// Everything goes out as the terminal's own escape sequences, written to
/// standard error in one stream. On Windows, `console::Term` moves the cursor
/// and clears lines with the old console calls instead, while the text goes
/// out as text; under Windows Terminal the two reach the screen by different
/// roads and drift apart, so messages landed on top of the bar and the bar
/// piled up once the window was resized.
///
/// The bar pads every line with spaces up to the width it is told, and
/// relies on that padding to reach the next row. Padding up to the edge is
/// what a resize breaks: the terminal then wraps the line again and the bar
/// redraws on the wrong rows. So the padding never reaches the screen: it
/// becomes "clear to the end of the row", and the move to the next row
/// happens only when something else is written after it. The bar is told the
/// window is very wide, so it never counts rows itself; when it clears its
/// line, this works out how many rows that line takes at the width the
/// window has now, and clears them all.
#[derive(Debug)]
struct BarTerm {
    term: console::Term,
    state: std::sync::Mutex<BarRow>,
}

#[derive(Debug, Default)]
struct BarRow {
    /// Visible width written since the start of the current row.
    width: usize,
    /// The bar asked to move past the end of this row; done on the next write.
    newline_due: bool,
}

impl BarTerm {
    /// What the bar is told: wide enough that it never wraps a line itself.
    const TOLD_WIDTH: u16 = 1000;

    fn new() -> Self {
        Self { term: console::Term::stderr(), state: Default::default() }
    }

    fn columns(&self) -> usize {
        usize::from(self.term.size().1).max(1)
    }

    fn out(&self, s: &str) -> std::io::Result<()> {
        use std::io::Write;
        std::io::stderr().lock().write_all(s.as_bytes())
    }

    fn row(&self) -> std::sync::MutexGuard<'_, BarRow> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl indicatif::TermLike for BarTerm {
    fn width(&self) -> u16 {
        Self::TOLD_WIDTH
    }
    fn height(&self) -> u16 {
        self.term.size().0
    }
    fn move_cursor_up(&self, n: usize) -> std::io::Result<()> {
        self.row().newline_due = false;
        if n > 0 {
            self.out(&format!("\x1b[{n}A"))?;
        }
        Ok(())
    }
    fn move_cursor_down(&self, n: usize) -> std::io::Result<()> {
        self.row().newline_due = false;
        if n > 0 {
            self.out(&format!("\x1b[{n}B"))?;
        }
        Ok(())
    }
    fn move_cursor_right(&self, n: usize) -> std::io::Result<()> {
        if n > 0 {
            self.out(&format!("\x1b[{n}C"))?;
        }
        Ok(())
    }
    fn move_cursor_left(&self, n: usize) -> std::io::Result<()> {
        if n > 0 {
            self.out(&format!("\x1b[{n}D"))?;
        }
        Ok(())
    }
    fn write_line(&self, s: &str) -> std::io::Result<()> {
        let mut row = self.row();
        let lead = if row.newline_due { "\r\n" } else { "" };
        *row = BarRow::default();
        self.out(&format!("{lead}{s}\x1b[K\r\n"))
    }
    fn write_str(&self, s: &str) -> std::io::Result<()> {
        let mut row = self.row();
        if s.is_empty() {
            return Ok(());
        }
        if s.bytes().all(|b| b == b' ') {
            // The padding up to the width the bar was told.
            row.newline_due = true;
            return self.out("\x1b[K");
        }
        let mut text = String::with_capacity(s.len() + 2);
        if row.newline_due {
            row.newline_due = false;
            row.width = 0;
            text.push_str("\r\n");
        }
        // Only what follows the last return counts for the current row.
        let tail = match s.rfind('\r') {
            Some(at) => {
                row.width = 0;
                &s[at + 1..]
            }
            None => s,
        };
        row.width += console::measure_text_width(tail);
        text.push_str(s);
        self.out(&text)
    }
    fn clear_line(&self) -> std::io::Result<()> {
        let mut row = self.row();
        // The rows this line takes now, after any resize of the window.
        let rows = row.width.div_ceil(self.columns()).max(1);
        *row = BarRow::default();
        let up = if rows > 1 { format!("\x1b[{}A", rows - 1) } else { String::new() };
        self.out(&format!("{up}\r\x1b[J"))
    }
    fn flush(&self) -> std::io::Result<()> {
        use std::io::Write;
        std::io::stderr().flush()
    }
}

/// Who asks to receive, in a few words.
fn who(request: &Request) -> String {
    let name = request.name.as_deref().unwrap_or("A computer that gives no name");
    match (request.address, request.route) {
        (Some(address), _) => format!("{name} ({address}, directly)"),
        (None, Some(Route::Relay)) => format!("{name} (through the relay)"),
        _ => name.to_string(),
    }
}

/// How long data may keep going through the relay before saying it is slow.
const RELAY_HINT_AFTER: Duration = Duration::from_secs(20);

/// Turns core events into what a person sees.
/// `ask` is where the answer goes when the receive asks what to do with
/// files that already exist; without it, nobody is asked. `stop` ends the
/// transfer if the person does not want it with the date of this computer
/// wrong; without it, that is only said.
async fn show_labelled(mut rx: EventRx, plain: bool, notify: bool, label: String, ask: Option<recv::AnswerTx>, approvals: Option<Approvals>, stop: Option<CancellationToken>) {
    let target = if plain { ProgressDrawTarget::hidden() } else { ProgressDrawTarget::term_like_with_hz(Box::new(BarTerm::new()), 20) };
    let bar = ProgressBar::with_draw_target(None, target);
    // A bar of fixed width, so the line stays well under the width of a
    // normal terminal: a line as wide as the window is wrapped again when the
    // window is resized, and the bar then redraws on the wrong rows.
    let bytes_style = ProgressStyle::with_template(
        "{msg:<9} [{bar:16.cyan/blue}] {bytes}/{total_bytes} {binary_bytes_per_sec} eta {eta}",
    )
    .expect("template")
    .progress_chars("=> ");
    let spinner_style = ProgressStyle::with_template("{spinner} {msg}").expect("template");
    bar.set_style(spinner_style.clone());
    let say = |bar: &ProgressBar, line: String| {
        if plain {
            eprintln!("{label}{line}");
        } else {
            bar.println(format!("{label}{line}"));
        }
    };
    let mut last_plain = Instant::now() - Duration::from_secs(60);
    let mut receivers: std::collections::BTreeMap<String, u64> = Default::default();
    let mut in_bytes_mode = false;
    let mut first_progress = true;
    let mut sending = String::new();
    // Set while data goes through the relay; cleared by a direct path.
    let mut relay_since: Option<tokio::time::Instant> = None;
    let mut relay_hinted = false;
    let mut last_data: Option<Instant> = None;
    let mut last_have = 0u64;
    // What came while a question waited for its answer.
    let mut held: std::collections::VecDeque<Event> = Default::default();
    // A line being read that a question asked for and no longer wants.
    let mut typing: Option<tokio::task::JoinHandle<Option<String>>> = None;

    loop {
        let hint_at = relay_since.filter(|_| !relay_hinted).map(|since| since + RELAY_HINT_AFTER);
        let event = tokio::select! {
            biased;
            _ = std::future::ready(()), if !held.is_empty() => held.pop_front().expect("one is held"),
            event = rx.recv() => match event {
                Some(event) => event,
                None => break,
            },
            _ = async { tokio::time::sleep_until(hint_at.unwrap()).await }, if hint_at.is_some() => {
                // Only worth saying while data is actually arriving that way;
                // a dead connection also falls back to the relay path.
                if last_data.is_none_or(|at| at.elapsed() > Duration::from_secs(5)) {
                    relay_since = Some(tokio::time::Instant::now());
                    continue;
                }
                relay_hinted = true;
                say(&bar, "Still going through the relay. The free public relays are slowed down on purpose; a direct connection, or a relay of your own (--relay), is far faster.".to_string());
                continue;
            }
        };
        match event {
            Event::Hashing { done, total } => {
                if !in_bytes_mode {
                    bar.set_style(bytes_style.clone());
                    bar.set_message("Preparing");
                    bar.set_length(total);
                    in_bytes_mode = true;
                    if plain {
                        say(&bar, format!("Preparing {} …", HumanBytes(total)));
                    }
                }
                bar.set_position(done);
            }
            Event::Ready { id, code, ticket, name, files, total } => {
                sending = name.clone();
                bar.finish_and_clear();
                in_bytes_mode = false;
                say(&bar, format!("Ready to send {} — {files} file(s), {}", style(&name).bold(), HumanBytes(total)));
                say(&bar, String::new());
                say(&bar, "On the other computer run:".to_string());
                say(&bar, String::new());
                if let Some(code) = code {
                    say(&bar, format!("    carrick receive {}", style(code).green().bold()));
                }
                if let Some(ticket) = ticket {
                    say(&bar, format!("    carrick receive {ticket}"));
                }
                say(&bar, String::new());
                say(&bar, format!("Waiting for receivers (transfer {id}). Ctrl+C stops; `carrick resume` offers it again."));
            }
            Event::Asks(request) => {
                let Some(approvals) = &approvals else { continue };
                // The latest word on how it is reached, and whether it is still there.
                while let Ok(event) = rx.try_recv() {
                    held.push_back(event);
                }
                let gone = |e: &Event| matches!(e, Event::AskedNoMore { receiver } if *receiver == request.receiver);
                if held.iter().any(gone) || held.iter().any(|e| matches!(e, Event::Asks(r) if r.receiver == request.receiver)) {
                    continue;
                }
                if notify {
                    system::notify("Carrick is waiting for you", &format!("{} wants to receive {sending}: let it?", who(&request)));
                }
                bar.suspend(|| {
                    eprintln!("\n{} entered the code of {sending}.", style(who(&request)).bold());
                    eprintln!("The other computer gives that name: check it is who you expect.");
                    eprint!("Let it receive? [y]es or [n]o: ");
                });
                // What was typed for a question that is over does not answer this one.
                if typing.as_ref().is_some_and(|t| t.is_finished()) {
                    typing = None;
                }
                loop {
                    let line = typing.get_or_insert_with(|| {
                        tokio::task::spawn_blocking(|| {
                            let mut line = String::new();
                            std::io::stdin().read_line(&mut line).ok().filter(|n| *n > 0).map(|_| line)
                        })
                    });
                    let line = tokio::select! {
                        line = line => line.ok().flatten(),
                        event = rx.recv() => {
                            let over = event.as_ref().is_none_or(gone);
                            // Changes in how this one is reached are not news now.
                            held.extend(event.filter(|e| !matches!(e, Event::Asks(r) if r.receiver == request.receiver)));
                            if over {
                                eprintln!("\nIt is not there any more; no need to answer.");
                                break;
                            }
                            continue;
                        }
                    };
                    typing = None;
                    let yes = match line.as_deref().map(|l| l.trim().to_lowercase()) {
                        Some(l) if l.starts_with('y') => true,
                        // End of input: nobody says yes.
                        Some(l) if l.starts_with('n') => false,
                        None => false,
                        Some(_) => {
                            eprint!("y or n? ");
                            continue;
                        }
                    };
                    if !approvals.answer(&request.receiver, yes) {
                        eprintln!("It is not there any more.");
                    }
                    break;
                }
            }
            Event::AskedNoMore { .. } => {}
            Event::Closes { at, first_copy } => {
                if let Some(at) = at {
                    let left = at.saturating_sub(carrick_core::home::now_secs()).div_ceil(60);
                    say(&bar, format!("It expires in {} h {:02} min: nobody can start receiving it after that.", left / 60, left % 60));
                } else if first_copy {
                    say(&bar, "It expires once someone has everything.".to_string());
                }
            }
            Event::Expired { finishing } => {
                say(&bar, format!("Expired: nobody else can receive it. {finishing} copy(ies) that had started go on to the end."))
            }
            Event::Port { wanted, used } if wanted == used => {}
            Event::Port { wanted, used } => say(&bar, format!(
                "Port {wanted} is in use by another program or transfer, so this one listens on port {used}. It still works, but a port \
                 opened by hand on the router does not help; choose another with --port."
            )),
            // The terminal sends at once; these come only from a line of sends.
            Event::Queued { name, .. } => say(&bar, format!("{name} is in line behind another send.")),
            Event::Paused => say(&bar, "Paused: another send goes first. It carries on by itself after.".to_string()),
            Event::ReceiverJoined { receiver } => say(&bar, format!("  > {receiver} connected")),
            Event::ReceiverRoute { receiver, route } => {
                let how = match route {
                    Route::Direct => "directly, computer to computer",
                    Route::Relay => "through the relay (still encrypted end to end)",
                };
                say(&bar, format!("  > {receiver} is reached {how}"));
            }
            Event::ReceiverRelayWhy { receiver, why } => say(&bar, format!("  > {receiver}: {why}")),
            Event::ReceiverName { receiver, name } => say(&bar, format!("  > {receiver} is {name}")),
            Event::SenderName { name } if name == carrick_core::home::ANONYMOUS => say(&bar, "Sent anonymously".to_string()),
            Event::SenderName { name } => say(&bar, format!("Sent from {name}")),
            // For the history, which the core writes.
            Event::ReceiverAddress { .. } | Event::SenderAddress { .. } => {}
            Event::ReceiverProgress { receiver, have, total } => {
                let percent = (have * 100).checked_div(total).unwrap_or(100);
                let previous = receivers.insert(receiver.clone(), percent);
                let step = if plain { 10 } else { 5 };
                if previous.map(|p| p / step) != Some(percent / step) {
                    say(&bar, format!("  > {receiver} has {percent}% ({} of {})", HumanBytes(have), HumanBytes(total)));
                }
            }
            Event::ReceiverDone { receiver } => {
                say(&bar, format!("  {} {receiver} has everything", style("ok").green()));
                if notify {
                    system::notify("Carrick: a receiver has everything", &format!("{sending} arrived complete at {receiver}"));
                }
            }
            Event::ReceiverPaused { receiver, have, total } => {
                say(&bar, format!("  > {receiver} paused at {}% ({} of {}); it carries on when resumed there", have.saturating_mul(100) / total.max(1), HumanBytes(have), HumanBytes(total)))
            }
            Event::ReceiverLeft { receiver } => say(&bar, format!("  > {receiver} disconnected")),
            // A send from the terminal takes no more files while it runs
            // (`carrick add` is for one that is stopped); said all the same.
            Event::Adding { .. } => {}
            Event::Grew { added, files, total } => {
                say(&bar, format!("Added {added} item(s): now {files} file(s), {}", HumanBytes(total)))
            }
            Event::AddFailed { reason } => say(&bar, format!("Not added: {reason}")),

            Event::Connecting { attempt } => {
                if attempt == 1 {
                    bar.set_style(spinner_style.clone());
                    bar.enable_steady_tick(Duration::from_millis(120));
                    bar.set_message("Looking for the sender…");
                    in_bytes_mode = false;
                    if plain {
                        say(&bar, "Looking for the sender…".to_string());
                    }
                }
            }
            Event::WaitingApproval => {
                bar.set_message("Waiting for the other computer to allow it…");
                if plain {
                    say(&bar, "Waiting for the other computer to allow it…".to_string());
                }
            }
            Event::Connected { route } => {
                let how = match route {
                    Route::Direct => {
                        relay_since = None;
                        "directly, computer to computer"
                    }
                    Route::Relay => {
                        relay_since.get_or_insert_with(tokio::time::Instant::now);
                        "through the relay (still encrypted end to end)"
                    }
                };
                say(&bar, format!("Connected {how}"));
            }
            Event::FindingPath { seconds } => {
                bar.set_message("Looking for the fastest path…");
                say(&bar, format!("Looking for a direct path, up to {seconds} s, before the copy starts…"));
            }
            Event::RelayWhy { why } => {
                // Said now, with its reason: no need for the general hint later.
                relay_hinted = true;
                say(&bar, format!("{why} The free public relays are slowed down on purpose; a relay of your own (--relay) is far faster."));
            }
            Event::RelayReport { path, .. } => {
                say(&bar, format!("A report of why was written on this computer, and sent to nobody: {}", path.display()));
            }
            Event::Listing { name, files, total } => {
                say(&bar, format!("Receiving {} — {files} file(s), {}", style(&name).bold(), HumanBytes(total)));
            }
            Event::Checking { done, total } => {
                if !in_bytes_mode {
                    bar.set_style(bytes_style.clone());
                    bar.set_length(total);
                    in_bytes_mode = true;
                }
                bar.set_message("Checking");
                bar.set_length(total);
                bar.set_position(done);
            }
            Event::AlreadyHave { files, bytes } => {
                say(&bar, format!("{files} file(s), {}, are already here and identical: they will not travel", HumanBytes(bytes)));
            }
            Event::Progress { have, total } => {
                if have > last_have {
                    last_data = Some(Instant::now());
                }
                last_have = have;
                if !in_bytes_mode {
                    bar.set_style(bytes_style.clone());
                    in_bytes_mode = true;
                }
                if first_progress {
                    first_progress = false;
                    if have > 0 && have < total {
                        say(&bar, format!("{} of {} are already here; continuing from there", HumanBytes(have), HumanBytes(total)));
                    }
                }
                bar.disable_steady_tick();
                bar.set_message("Receiving");
                bar.set_length(total);
                bar.set_position(have);
                if plain && last_plain.elapsed() >= Duration::from_secs(2) {
                    last_plain = Instant::now();
                    let percent = (have * 100).checked_div(total).unwrap_or(100);
                    say(&bar, format!("{percent}%  {} of {}", HumanBytes(have), HumanBytes(total)));
                }
            }
            Event::Waiting { reason, seconds } => {
                first_progress = true;
                // The connection is gone; the route starts over with the next one.
                relay_since = None;
                say(&bar, format!("{} {reason}. Trying again in {seconds} s…", style("Interrupted:").yellow()));
            }
            Event::Saving { done, total } => {
                if in_bytes_mode {
                    bar.set_style(spinner_style.clone());
                    bar.enable_steady_tick(Duration::from_millis(120));
                    in_bytes_mode = false;
                }
                bar.set_message(format!("Saving files {done}/{total}"));
            }
            Event::Done { .. } => {}
            Event::AlreadyExist { files, bytes, examples } => {
                let Some(ask) = &ask else { continue };
                let like = examples.join(", ");
                bar.suspend(|| {
                    eprintln!(
                        "\n{files} file(s), {}, already exist in the destination with different content (like {like}).",
                        HumanBytes(bytes)
                    );
                    eprint!("[r]eplace them, [s]kip them, or [k]eep both (the incoming ones saved beside)? ");
                });
                let answer = loop {
                    let line = tokio::task::spawn_blocking(|| {
                        let mut line = String::new();
                        std::io::stdin().read_line(&mut line).map(|_| line)
                    })
                    .await;
                    match line.ok().and_then(Result::ok).map(|l| l.trim().to_lowercase()) {
                        Some(l) if l.starts_with('r') => break Existing::Replace,
                        Some(l) if l.starts_with('s') => break Existing::Skip,
                        Some(l) if l.starts_with('k') => break Existing::KeepBoth,
                        // End of input: keep both, which loses nothing.
                        None => break Existing::KeepBoth,
                        Some(_) => eprint!("r, s or k? "),
                    }
                };
                let _ = ask.send(answer);
            }
            Event::WrongDate { today } => {
                say(&bar, String::new());
                say(&bar, format!("The date of this computer looks wrong: it says {}.", style(date::day(today)).bold()));
                say(&bar, "With it, the other computer may not find this one.".to_string());
                let Some(stop) = &stop else {
                    say(&bar, "Put it right, and Carrick goes on by itself; or use --ignore-date to copy anyway.".to_string());
                    continue;
                };
                bar.suspend(|| eprint!("Put it right and Carrick goes on by itself. Or: [c]opy anyway, or [d]o not copy? "));
                'asking: loop {
                    let mut line = tokio::task::spawn_blocking(|| {
                        let mut line = String::new();
                        std::io::stdin().read_line(&mut line).map(|n| (n > 0).then_some(line))
                    });
                    let line = loop {
                        tokio::select! {
                            line = &mut line => break line.ok().and_then(Result::ok).flatten(),
                            _ = stop.cancelled() => break 'asking,
                            // The date may be put right instead of answering.
                            event = rx.recv() => {
                                let over = matches!(event, None | Some(Event::DateSettled));
                                held.extend(event);
                                if over {
                                    eprintln!();
                                    break 'asking;
                                }
                            }
                        }
                    };
                    match line.map(|l| l.trim().to_lowercase()) {
                        Some(l) if l.starts_with('c') => break date::ignore(),
                        Some(l) if l.starts_with('d') => break stop.cancel(),
                        // End of input: nobody answers; it stays as it was.
                        None => break,
                        Some(_) => eprint!("c or d? "),
                    }
                }
            }
            Event::DateSettled => say(&bar, "The date no longer stands in the way; going on.".to_string()),
            Event::Note(text) => say(&bar, text),
        }
    }
    bar.finish_and_clear();
}

/// What the terminal shows of the log, by how many `-v` were given. With none,
/// only errors, and not the one iroh's relay transport logs when it closes
/// without ever reaching a relay ("relay_recv_channel closed", seen with no
/// Internet on 2026-12-16): Carrick already says no relay is reachable.
fn log_filter(verbose: u8) -> &'static str {
    match verbose {
        0 => "error,iroh::socket::transports::relay=off",
        1 => "carrick_core=debug,warn",
        _ => "debug",
    }
}

#[cfg(test)]
mod tests {
    use super::log_filter;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// What the terminal would show of a few log lines, with a filter.
    fn shown(filter: &str) -> String {
        let out = Captured::default();
        let writer = out.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::error!(target: "iroh::socket::transports::relay", "relay_recv_channel closed");
            tracing::error!(target: "iroh::socket", "something else went wrong");
            tracing::error!(target: "carrick_core::send", "a real problem");
            tracing::warn!(target: "carrick_core::send", "only a warning");
        });
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        text
    }

    #[test]
    fn without_v_the_relay_closing_noise_is_not_shown() {
        let plain = shown(log_filter(0));
        assert!(!plain.contains("relay_recv_channel closed"), "{plain}");
        assert!(plain.contains("something else went wrong"), "{plain}");
        assert!(plain.contains("a real problem"), "{plain}");
        assert!(!plain.contains("only a warning"), "{plain}");
        // Asked for more, everything shows.
        assert!(shown(log_filter(2)).contains("relay_recv_channel closed"));
    }
}
