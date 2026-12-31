//! Offering files: fingerprint them, publish the transfer, serve receivers.

use std::{
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use anyhow::{bail, ensure, Context, Result};
use iroh::protocol::Router;
use iroh_blobs::{
    api::{
        blobs::{AddBytesOptions, AddPathOptions, AddProgressItem, ImportMode},
        Store, TempTag,
    },
    hashseq::HashSeq,
    store::fs::FsStore,
    BlobFormat, Hash, HashAndFormat,
};
use n0_future::{BufferedStreamExt, StreamExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use walkdir::WalkDir;

use crate::{
    access::{Code, SenderKeys, Ticket},
    approval::Approvals,
    choices::Expiry,
    date,
    lan,
    lock::Unlocked,
    events::{emit, Event, EventTx, Turn},
    gate::{Door, Gate},
    home::{decode_key, now_secs, Home, Record, Role, State},
    manifest::{manifest_path, FileEntry, Manifest, MANIFEST_FORMAT},
    net::{self, NetOptions, RelayChoice},
    proto::ALPN,
    report::Reports,
    running,
};

const ROOT_TAG: &str = "carrick-root";
/// Files fingerprinted at the same time. Kept low so a big send does not
/// take over the machine.
const HASH_PARALLELISM: usize = 2;

#[derive(Debug)]
pub struct SendOptions {
    /// Files and folders to send.
    pub paths: Vec<PathBuf>,
    /// Give a long ticket instead of a four-word code.
    pub ticket: bool,
    /// Stop once this many receivers have everything. `None`: serve until stopped.
    pub receivers: Option<u32>,
    pub net: NetOptions,
    /// When to be on the network, for a send that waits in line behind
    /// others. `None`: at once, and all the time.
    pub turn: Option<Turn>,
    /// Where more files to add come from while it is offered. `None`: it
    /// keeps what it was given.
    pub adds: Option<Adds>,
    /// Do not tell receivers this computer's name, and have their Carrick
    /// write down neither it nor this computer's address. The copy still goes
    /// directly when it can.
    pub anonymous: bool,
    /// When it stops being offered by itself.
    pub expires: Expiry,
    /// Ask the person before anyone receives, through these. None: whoever
    /// has the code receives.
    pub approvals: Option<Approvals>,
    /// That whoever starts it may (see `lock`).
    pub unlocked: Unlocked,
}

/// How long an expired send waits for a copy that had started and is not
/// connected (paused there, or cut off) to come back and finish.
pub const LATE_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// How often an expiring send looks at the clock, besides at its moment: the
/// computer may have slept, or its date may have been put right.
const LOOK_AT_CLOCK: Duration = Duration::from_secs(30);

/// What is said of files to add to a send that is offered no more.
const EXPIRED_NO_ADD: &str = "this send has expired; send the files on their own";

/// Files to add to a send while it runs: whoever shows the send keeps one
/// end and gives the other to [`send`] or [`resume_send`]. What comes of each
/// addition is told as [`Event::Adding`], [`Event::Grew`] or
/// [`Event::AddFailed`].
#[derive(Clone)]
pub struct Adds {
    tx: mpsc::UnboundedSender<Vec<PathBuf>>,
    rx: std::sync::Arc<std::sync::Mutex<Option<mpsc::UnboundedReceiver<Vec<PathBuf>>>>>,
}

impl Adds {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self { tx, rx: std::sync::Arc::new(std::sync::Mutex::new(Some(rx))) }
    }

    /// Adds these files and folders to the send, after what it holds.
    pub fn add(&self, paths: Vec<PathBuf>, _by: Unlocked) {
        let _ = self.tx.send(paths);
    }

    fn take(&self) -> Option<mpsc::UnboundedReceiver<Vec<PathBuf>>> {
        self.rx.lock().expect("adds").take()
    }
}

impl Default for Adds {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Adds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Adds")
    }
}

/// Resolves with the next answer about who may receive, or after a moment, to
/// take away the questions of whoever left; never on a send that does not ask.
async fn next_answer(answered: &mut Option<tokio::sync::watch::Receiver<u64>>) {
    match answered {
        Some(rx) => {
            let _ = tokio::time::timeout(Duration::from_secs(5), rx.changed()).await;
        }
        None => std::future::pending().await,
    }
}

/// The next files to add; never, when nobody can add any.
async fn next_add(rx: &mut Option<mpsc::UnboundedReceiver<Vec<PathBuf>>>) -> Vec<PathBuf> {
    if let Some(paths) = match rx {
        Some(rx) => rx.recv().await,
        None => None,
    } {
        return paths;
    }
    *rx = None;
    std::future::pending().await
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    /// The wanted number of receivers finished.
    Completed { receivers: u32 },
    /// Stopped from outside; the transfer stays resumable.
    Stopped { receivers: u32 },
    /// Its time passed and nobody has everything: it is over.
    Expired,
}

struct Planned {
    absolute: PathBuf,
    entry: FileEntry,
}

/// Lists what the given paths contain, without reading file contents.
fn plan(paths: &[PathBuf]) -> Result<(String, Vec<Planned>, Vec<String>)> {
    ensure!(!paths.is_empty(), "nothing to send");
    let mut files = Vec::new();
    let mut empty_dirs = Vec::new();
    let mut top_names = std::collections::HashSet::new();
    for given in paths {
        let absolute = std::path::absolute(given)
            .with_context(|| format!("{} is not a usable path", given.display()))?;
        let meta = std::fs::symlink_metadata(&absolute)
            .with_context(|| format!("{} does not exist", given.display()))?;
        let top = absolute
            .file_name()
            .with_context(|| format!("{} has no name to send it under", given.display()))?
            .to_owned();
        ensure!(
            top_names.insert(top.to_string_lossy().to_lowercase()),
            "two of the things to send are both called {:?}",
            top
        );
        let parent = absolute.parent().unwrap_or(Path::new("")).to_path_buf();
        if meta.is_file() {
            files.push(planned(&absolute, &parent, &meta)?);
            continue;
        }
        ensure!(meta.is_dir(), "{} is neither a file nor a folder", given.display());
        for entry in WalkDir::new(&absolute).follow_links(false) {
            let entry = entry.with_context(|| format!("reading {}", absolute.display()))?;
            let kind = entry.file_type();
            if kind.is_file() {
                let meta = entry.metadata()?;
                files.push(planned(entry.path(), &parent, &meta)?);
            } else if kind.is_dir() {
                let is_empty = std::fs::read_dir(entry.path())
                    .map(|mut d| d.next().is_none())
                    .unwrap_or(false);
                if is_empty {
                    let relative = entry.path().strip_prefix(&parent)?;
                    empty_dirs.push(manifest_path(relative)?);
                }
            }
            // Symbolic links and junctions are not followed and not sent.
        }
    }
    files.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));
    empty_dirs.sort();
    let name = if paths.len() == 1 {
        files
            .first()
            .map(|f| f.entry.path.split('/').next().unwrap_or_default().to_string())
            .or_else(|| empty_dirs.first().map(|d| d.split('/').next().unwrap_or_default().to_string()))
            .unwrap_or_default()
    } else {
        format!("{} items", paths.len())
    };
    ensure!(
        !files.is_empty() || !empty_dirs.is_empty(),
        "there is nothing to send in what you chose"
    );
    Ok((name, files, empty_dirs))
}

fn planned(path: &Path, parent: &Path, meta: &std::fs::Metadata) -> Result<Planned> {
    let relative = path.strip_prefix(parent)?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o7777)
    };
    #[cfg(not(unix))]
    let mode = None;
    Ok(Planned {
        absolute: path.to_path_buf(),
        entry: FileEntry {
            path: manifest_path(relative)?,
            size: meta.len(),
            mtime,
            mode,
        },
    })
}

/// Fingerprints files in place, in the order given. `adding`: these join a
/// send already offered, told as [`Event::Adding`] instead of `Hashing`.
async fn fingerprint(store: &Store, files: Vec<Planned>, events: &EventTx, adding: bool) -> Result<Vec<(FileEntry, TempTag)>> {
    let total: u64 = files.iter().map(|f| f.entry.size).sum();
    let tell = move |done: u64| if adding { Event::Adding { done, total } } else { Event::Hashing { done, total } };
    emit(events, tell(0));
    let done = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));

    let mut results = n0_future::stream::iter(files.into_iter().enumerate())
        .map(|(index, file)| {
            let store = store.clone();
            let events = events.clone();
            let done = done.clone();
            async move {
                let mut stream = store
                    .add_path_with_opts(AddPathOptions {
                        path: file.absolute.clone(),
                        mode: ImportMode::TryReference,
                        format: BlobFormat::Raw,
                    })
                    .stream()
                    .await;
                let mut last = 0u64;
                loop {
                    let item = stream.next().await.with_context(|| {
                        format!("fingerprinting {} stopped early", file.absolute.display())
                    })?;
                    match item {
                        AddProgressItem::OutboardProgress(offset) => {
                            let delta = offset.saturating_sub(last);
                            last = offset;
                            let now = done.fetch_add(delta, std::sync::atomic::Ordering::Relaxed) + delta;
                            emit(&events, tell(now));
                        }
                        AddProgressItem::Error(cause) => {
                            bail!("could not read {}: {cause}", file.absolute.display());
                        }
                        AddProgressItem::Done(tag) => {
                            let delta = file.entry.size.saturating_sub(last);
                            let now = done.fetch_add(delta, std::sync::atomic::Ordering::Relaxed) + delta;
                            emit(&events, tell(now));
                            return anyhow::Ok((index, file.entry, tag));
                        }
                        _ => {}
                    }
                }
            }
        })
        .buffered_unordered(HASH_PARALLELISM)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    results.sort_by_key(|(index, _, _)| *index);
    Ok(results.into_iter().map(|(_, entry, tag)| (entry, tag)).collect())
}

/// Stores a transfer's root: its file list, then each file's hash, in order.
async fn store_root(store: &Store, manifest: &Manifest, files: impl IntoIterator<Item = Hash>) -> Result<Hash> {
    let manifest_tag = store.add_bytes(manifest.to_bytes()).temp_tag().await?;
    let sequence: HashSeq = std::iter::once(manifest_tag.hash()).chain(files).collect();
    let root_tag = store
        .add_bytes_with_opts(AddBytesOptions {
            data: sequence.into(),
            format: BlobFormat::HashSeq,
        })
        .temp_tag()
        .await?;
    let root = root_tag.hash();
    // A named tag keeps the transfer in the store across restarts.
    store.tags().set(ROOT_TAG, HashAndFormat::hash_seq(root)).await?;
    store.sync_db().await?;
    Ok(root)
}

/// Fingerprints every file in place and stores the transfer's root.
async fn import(store: &Store, name: String, files: Vec<Planned>, empty_dirs: Vec<String>, events: &EventTx) -> Result<(Hash, Manifest)> {
    let results = fingerprint(store, files, events, false).await?;
    let manifest = Manifest {
        format: MANIFEST_FORMAT,
        name,
        files: results.iter().map(|(entry, _)| entry.clone()).collect(),
        empty_dirs,
    };
    // The temporary tags in `results` keep the files until the root holds them.
    let root = store_root(store, &manifest, results.iter().map(|(_, tag)| tag.hash())).await?;
    Ok((root, manifest))
}

/// The first part of a path in a file list: what was chosen to send.
fn top(path: &str) -> String {
    path.split('/').next().unwrap_or_default().to_lowercase()
}

/// Adds files and folders to a prepared send. Only the new ones are
/// fingerprinted, and they go after the old ones, in a new root whose list
/// starts with the old list unchanged: a receiver half way keeps what it
/// has, and the code stays the same. The record is saved with the new root;
/// nobody counts as having everything any more.
async fn grow(home: &Home, store: &Store, record: &mut Record, root: Hash, manifest: &Manifest, paths: &[PathBuf], events: &EventTx) -> Result<(Hash, Manifest)> {
    ensure!(
        record.code.is_some(),
        "a send with a long ticket cannot take more files: the ticket names exactly what it holds. Send them on their own."
    );
    let (_, files, empty_dirs) = plan(paths)?;
    let taken: std::collections::HashSet<String> =
        manifest.files.iter().map(|f| top(&f.path)).chain(manifest.empty_dirs.iter().map(|d| top(d))).collect();
    let mut sources = Vec::new();
    for given in paths {
        let absolute = std::path::absolute(given).unwrap_or_else(|_| given.clone());
        let name = absolute.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        ensure!(!taken.contains(&name.to_lowercase()), "{name} is already in this send");
        sources.push(absolute);
    }
    let (hashes, _) = load_listing(store, root).await?;
    let added = fingerprint(store, files, events, true).await?;
    let mut grown = manifest.clone();
    grown.files.extend(added.iter().map(|(entry, _)| entry.clone()));
    grown.empty_dirs.extend(empty_dirs);
    let new_root = store_root(store, &grown, hashes[1..].iter().copied().chain(added.iter().map(|(_, tag)| tag.hash()))).await?;
    record.sources.extend(sources);
    record.root = Some(new_root.to_hex().to_string());
    record.total_bytes = grown.total_bytes();
    record.files = grown.files.len() as u64;
    record.finished_receivers.clear();
    home.save(record)?;
    Ok((new_root, grown))
}

/// What [`grow`] did, told to whoever shows the send.
fn tell_grown(events: &EventTx, before: &Manifest, after: &Manifest) {
    emit(
        events,
        Event::Grew {
            added: (after.files.len() + after.empty_dirs.len()).saturating_sub(before.files.len() + before.empty_dirs.len()) as u64,
            files: after.files.len() as u64,
            total: after.total_bytes(),
        },
    );
}

/// Adds files and folders to a send that is not running now (paused, or
/// interrupted): it is offered with them when it is resumed.
pub async fn add_to_stopped(home: &Home, id: &str, paths: Vec<PathBuf>, events: EventTx, _by: Unlocked) -> Result<()> {
    let mut record = home.load(id)?.with_context(|| format!("there is no transfer {id}"))?;
    ensure!(record.role == Role::Send, "transfer {id} is a receive; only a send can take more files");
    ensure!(record.state == State::Active, "transfer {id} is over; send the files on their own");
    ensure!(!record.has_expired(), EXPIRED_NO_ADD);
    let _claim = home.claim(id)?;
    let root: Hash = record
        .root
        .clone()
        .with_context(|| format!("transfer {id} was interrupted while preparing; send the files again"))?
        .parse()
        .map_err(|_| anyhow::anyhow!("damaged root in transfer record"))?;
    let store = FsStore::load(&record.store).await.map_err(|e| anyhow::anyhow!("open store: {e}"))?;
    let result = async {
        let (_, manifest) = load_listing(&store, root).await?;
        let (_, grown) = grow(home, &store, &mut record, root, &manifest, &paths, &events).await?;
        tell_grown(&events, &manifest, &grown);
        anyhow::Ok(())
    }
    .await;
    store.shutdown().await.ok();
    result
}

/// The hash of a transfer's file list: the first entry of its root.
pub(crate) async fn first_child(store: &Store, root: Hash) -> Result<Hash> {
    let bytes = store.get_bytes(root).await.context("the transfer's root is missing from the store")?;
    let sequence = HashSeq::try_from(bytes).map_err(|e| anyhow::anyhow!("damaged transfer root: {e}"))?;
    let first = sequence.iter().next().context("the transfer is empty")?;
    Ok(first)
}

/// Reads the manifest of a transfer already in the store.
pub(crate) async fn load_listing(store: &Store, root: Hash) -> Result<(Vec<Hash>, Manifest)> {
    let bytes = store.get_bytes(root).await.context("the transfer's root is missing from the store")?;
    let sequence = HashSeq::try_from(bytes).map_err(|e| anyhow::anyhow!("damaged transfer root: {e}"))?;
    let hashes: Vec<Hash> = sequence.iter().collect();
    let manifest_hash = *hashes.first().context("the transfer is empty")?;
    let manifest_bytes = store.get_bytes(manifest_hash).await.context("the file list is missing from the store")?;
    let manifest = Manifest::from_bytes(&manifest_bytes)?;
    ensure!(
        hashes.len() == manifest.files.len() + 1,
        "the file list and the transfer do not match"
    );
    Ok((hashes, manifest))
}

/// Checks that what was fingerprinted is still what is on disk.
fn check_unchanged(record: &Record, manifest: &Manifest) -> Result<()> {
    let mut by_path = std::collections::HashMap::new();
    for source in &record.sources {
        let parent = source.parent().unwrap_or(Path::new("")).to_path_buf();
        if let Some(top) = source.file_name().and_then(|n| n.to_str()) {
            by_path.insert(top.to_string(), parent);
        }
    }
    for file in &manifest.files {
        let top = file.path.split('/').next().unwrap_or_default();
        let Some(parent) = by_path.get(top) else {
            bail!("the record of this transfer no longer matches its file list");
        };
        let mut path = parent.clone();
        for part in file.path.split('/') {
            path.push(part);
        }
        let meta = std::fs::metadata(&path)
            .with_context(|| format!("{} is gone; send it again to make a new transfer", path.display()))?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        if meta.len() != file.size || mtime != file.mtime {
            bail!(
                "{} changed since this transfer was prepared; send it again to make a new transfer",
                path.display()
            );
        }
    }
    Ok(())
}

fn new_id() -> String {
    use rand::RngExt;
    let bytes: [u8; 5] = rand::rng().random();
    hex::encode(bytes)
}

/// Sends files: prepares a new transfer and serves it.
pub async fn send(home: &Home, opts: SendOptions, events: EventTx, stop: CancellationToken) -> Result<SendOutcome> {
    let (name, files, empty_dirs) = plan(&opts.paths)?;

    let (code, keys) = if opts.ticket {
        (None, SenderKeys::random())
    } else {
        let code = Code::generate();
        let for_keys = code.clone();
        let keys = tokio::task::spawn_blocking(move || SenderKeys::from_code(&for_keys)).await??;
        (Some(code), keys)
    };

    let id = new_id();
    let claim = home.claim(&id)?;
    let (events, watching) = running::watch(home, &id, events);
    let store_dir = home.transfer_dir(&id).join("store");
    let mut record = Record {
        id: id.clone(),
        role: Role::Send,
        state: State::Active,
        created: now_secs(),
        updated: 0,
        code: code.as_ref().map(|c| c.to_string()),
        key: None,
        endpoint_secret: hex::encode(keys.endpoint_secret),
        auth_key: hex::encode(keys.auth_key),
        root: None,
        name: name.clone(),
        total_bytes: files.iter().map(|f| f.entry.size).sum(),
        files: files.len() as u64,
        sources: opts
            .paths
            .iter()
            .map(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone()))
            .collect(),
        dest: None,
        store: store_dir.clone(),
        relay: opts.net.relay.to_setting(),
        receivers_wanted: opts.receivers,
        finished_receivers: Vec::new(),
        overwrite: false,
        existing: None,
        saved: Vec::new(),
        anonymous: opts.anonymous,
        expires_at: None,
        first_copy: opts.expires == Expiry::FirstCopy,
        closed: false,
        started: Vec::new(),
        approve: opts.approvals.is_some(),
        approved: Vec::new(),
        denied: Vec::new(),
    };
    home.save(&mut record)?;

    tokio::fs::create_dir_all(&store_dir).await?;
    let store = FsStore::load(&store_dir).await.map_err(|e| anyhow::anyhow!("open store: {e}"))?;
    let prepared = tokio::select! {
        res = import(&store, name, files, empty_dirs, &events) => res,
        _ = stop.cancelled() => {
            store.shutdown().await.ok();
            drop(claim);
            home.remove(&id)?;
            return Ok(SendOutcome::Stopped { receivers: 0 });
        }
    };
    let (root, manifest) = match prepared {
        Ok(v) => v,
        Err(e) => {
            store.shutdown().await.ok();
            drop(claim);
            home.remove(&id)?;
            return Err(e);
        }
    };
    record.root = Some(root.to_hex().to_string());
    // Its time counts from now, when it can be received, not from before
    // the files were fingerprinted.
    record.expires_at = opts.expires.seconds().map(|s| now_secs() + s);
    home.save(&mut record)?;

    let adds = opts.adds.as_ref().and_then(Adds::take);
    let outcome = serve(home, record, store, root, manifest, opts.net, opts.turn, adds, opts.approvals, events, stop).await;
    if matches!(outcome, Ok(SendOutcome::Completed { .. })) {
        watching.remember(home, &id);
    }
    drop(claim);
    outcome
}

/// Serves again a transfer prepared earlier, e.g. after a restart. If it asks
/// before anyone receives and there are no `approvals`, nobody is there to
/// answer: only those approved before get in.
#[allow(clippy::too_many_arguments)]
pub async fn resume_send(home: &Home, mut record: Record, turn: Option<Turn>, adds: Option<Adds>, approvals: Option<Approvals>, events: EventTx, stop: CancellationToken) -> Result<SendOutcome> {
    ensure!(record.role == Role::Send, "transfer {} is not a send", record.id);
    let _claim = home.claim(&record.id)?;
    if record.is_spent() {
        // Its time passed while nothing ran it: not even the network is touched.
        return end_spent(home, &mut record);
    }
    let (events, watching) = running::watch(home, &record.id, events);
    let id = record.id.clone();
    let root_hex = record
        .root
        .clone()
        .with_context(|| format!("transfer {} was interrupted while preparing; send the files again", record.id))?;
    let root: Hash = root_hex.parse().map_err(|_| anyhow::anyhow!("damaged root in transfer record"))?;
    let store = FsStore::load(&record.store).await.map_err(|e| anyhow::anyhow!("open store: {e}"))?;
    let listing = load_listing(&store, root).await;
    let (_, manifest) = match listing.and_then(|l| check_unchanged(&record, &l.1).map(|_| l)) {
        Ok(v) => v,
        Err(e) => {
            store.shutdown().await.ok();
            return Err(e);
        }
    };
    let net = NetOptions {
        relay: RelayChoice::from_setting(record.relay.as_deref())?,
        ..NetOptions::from_env(home)?
    };
    let adds = adds.as_ref().and_then(Adds::take);
    let outcome = serve(home, record, store, root, manifest, net, turn, adds, approvals, events, stop).await;
    if matches!(outcome, Ok(SendOutcome::Completed { .. })) {
        watching.remember(home, &id);
    }
    outcome
}

/// Ends a send that expired with no copy half way.
fn end_spent(home: &Home, record: &mut Record) -> Result<SendOutcome> {
    let receivers = record.finished_receivers.len() as u32;
    record.closed = true;
    record.state = if receivers > 0 { State::Done } else { State::Cancelled };
    home.save(record)?;
    let _ = std::fs::remove_dir_all(&record.store);
    Ok(if receivers > 0 { SendOutcome::Completed { receivers } } else { SendOutcome::Expired })
}

/// Ends the sends of this computer that expired while nothing ran them, so
/// that nobody is asked whether to resume them.
pub fn end_expired(home: &Home) {
    for record in home.list().unwrap_or_default().into_iter().filter(Record::is_spent) {
        let Ok(_claim) = home.claim(&record.id) else { continue };
        // Read again now that no other Carrick can be changing it.
        if let Ok(Some(mut record)) = home.load(&record.id) {
            if record.is_spent() {
                if let Err(e) = end_spent(home, &mut record) {
                    tracing::warn!("ending the expired send {}: {e:#}", record.id);
                }
            }
        }
    }
}

/// The end of a send that expires, while it runs.
struct Closing {
    door: Door,
    changed: tokio::sync::watch::Receiver<u64>,
    /// Its moment, by a clock that does not go back when the date is changed.
    due: Option<tokio::time::Instant>,
    /// Since when no copy half way is connected, once it is closed.
    alone: Option<tokio::time::Instant>,
    told: bool,
}

impl Closing {
    /// None for a send that never expires.
    fn of(record: &Record) -> Option<Self> {
        if !record.expires() {
            return None;
        }
        let left = record.expires_at.map(|at| Duration::from_secs(at.saturating_sub(now_secs())));
        let due = left.map(|left| tokio::time::Instant::now() + left);
        let door = Door::new(!record.has_expired(), due, record.first_copy, record.started.iter().filter_map(|id| id.parse().ok()));
        Some(Self {
            changed: door.watch(),
            door,
            due,
            alone: None,
            told: false,
        })
    }

    /// Closes the send if its moment came, writes down who got in, and says
    /// whether it is over: closed, and with no copy left to finish.
    fn look(&mut self, home: &Home, record: &mut Record, gate: Option<&Gate>, events: &EventTx) -> Result<bool> {
        let now = tokio::time::Instant::now();
        if record.has_expired() {
            self.door.close();
        }
        let closed = !self.door.is_open();
        // In this order: whoever got in before it closed is in the list.
        let started: Vec<String> = self.door.let_in().iter().map(|id| id.to_string()).collect();
        if closed != record.closed || started != record.started {
            record.closed = closed;
            record.started = started;
            home.save(record)?;
        }
        if !closed {
            return Ok(false);
        }
        let finishing = record.unfinished_copies().count() as u32;
        if finishing == 0 {
            return Ok(true);
        }
        if !self.told {
            self.told = true;
            emit(events, Event::Expired { finishing });
        }
        if gate.is_some_and(|gate| gate.is_any_connected(record.unfinished_copies())) {
            self.alone = None;
            return Ok(false);
        }
        Ok(now - *self.alone.get_or_insert(now) >= LATE_WAIT)
    }

    /// Resolves when it is worth looking again.
    async fn wake(closing: &mut Option<Self>) {
        let Some(closing) = closing else { return std::future::pending().await };
        let next = tokio::time::Instant::now() + LOOK_AT_CLOCK;
        let next = closing.due.filter(|_| closing.door.is_open()).map_or(next, |due| due.min(next));
        tokio::select! {
            _ = tokio::time::sleep_until(next) => {}
            _ = closing.changed.changed() => {}
        }
    }
}

fn has_turn(turn: &Option<Turn>) -> bool {
    turn.as_ref().is_none_or(|t| *t.borrow())
}

/// Waits until it is this send's turn. False if it was stopped first.
async fn wait_for_turn(turn: &mut Option<Turn>, stop: &CancellationToken) -> bool {
    let Some(t) = turn else { return true };
    tokio::select! {
        // Whoever kept the line is gone: nothing holds this send back.
        _ = t.wait_for(|go| *go) => true,
        _ = stop.cancelled() => false,
    }
}

/// Resolves when this send must give way to another.
async fn turn_taken(turn: &mut Option<Turn>) {
    match turn {
        Some(t) => {
            if t.wait_for(|go| !*go).await.is_err() {
                std::future::pending::<()>().await;
            }
        }
        None => std::future::pending::<()>().await,
    }
}

/// Adds the receivers that finished to the record, saving it if any is new.
fn note_finished(home: &Home, record: &mut Record, gate: &Gate) -> Result<()> {
    let mut changed = false;
    for id in gate.finished() {
        let id = id.to_string();
        if !record.finished_receivers.contains(&id) {
            record.finished_receivers.push(id);
            changed = true;
        }
    }
    if changed {
        home.save(record)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn serve(
    home: &Home,
    mut record: Record,
    store: FsStore,
    mut root: Hash,
    mut manifest: Manifest,
    net_opts: NetOptions,
    mut turn: Option<Turn>,
    mut adds: Option<mpsc::UnboundedReceiver<Vec<PathBuf>>>,
    approvals: Option<Approvals>,
    events: EventTx,
    stop: CancellationToken,
) -> Result<SendOutcome> {
    let keys = SenderKeys {
        endpoint_secret: decode_key(&record.endpoint_secret)?,
        auth_key: decode_key(&record.auth_key)?,
    };
    let mut been_on = false;
    let reports = Reports::new(home);
    // What the record says goes before who is there to answer.
    let approvals = record.approve.then(|| approvals.unwrap_or_else(Approvals::unattended));
    if let Some(approvals) = &approvals {
        approvals.recall(record.approved.iter(), record.denied.iter());
    }
    let mut answered = approvals.as_ref().map(Approvals::watch);
    let mut closing = Closing::of(&record);
    if closing.is_some() {
        emit(&events, Event::Closes { at: record.expires_at, first_copy: record.first_copy });
    }
    // Each round puts the transfer on the network until it ends, or until
    // another send is let go first; then it waits and comes back.
    // Files added while it is offered, or while it waits for its turn: the
    // send grows in place, and connected receivers are told (see `Gate`).
    macro_rules! add_now {
        ($paths:expr, $gate:expr) => {{
            let grown = if closing.as_ref().is_some_and(|c| !c.door.is_open()) {
                Some(Err(anyhow::anyhow!(EXPIRED_NO_ADD)))
            } else { tokio::select! {
                res = grow(home, &store, &mut record, root, &manifest, &$paths, &events) => Some(res),
                _ = stop.cancelled() => None,
            } };
            match grown {
                Some(Ok((new_root, new_manifest))) => {
                    tell_grown(&events, &manifest, &new_manifest);
                    root = new_root;
                    manifest = new_manifest;
                    if let Some(gate) = $gate {
                        gate.set_root(*root.as_bytes());
                    }
                }
                Some(Err(e)) => emit(&events, Event::AddFailed { reason: format!("{e:#}") }),
                None => emit(&events, Event::AddFailed { reason: "stopped before the files were added".into() }),
            }
        }};
    }
    let outcome = 'rounds: loop {
        if !has_turn(&turn) {
            emit(
                &events,
                if been_on {
                    Event::Paused
                } else {
                    Event::Queued {
                        id: record.id.clone(),
                        code: record.code.clone(),
                        name: manifest.name.clone(),
                        files: manifest.files.len() as u64,
                        total: manifest.total_bytes(),
                    }
                },
            );
            loop {
                if let Some(closing) = &mut closing {
                    if closing.look(home, &mut record, None, &events)? {
                        break 'rounds SendOutcome::Expired;
                    }
                }
                tokio::select! {
                    _ = Closing::wake(&mut closing) => {}
                    go = wait_for_turn(&mut turn, &stop) => {
                        if !go {
                            break 'rounds SendOutcome::Stopped { receivers: record.finished_receivers.len() as u32 };
                        }
                        break;
                    }
                    paths = next_add(&mut adds) => add_now!(paths, None::<&Gate>),
                }
            }
        }
        been_on = true;
        let (endpoint, _book) = match net::bind(keys.secret_key(), &net_opts).await {
            Ok(v) => v,
            Err(e) => {
                store.shutdown().await.ok();
                return Err(e);
            }
        };
        if let Some((wanted, used)) = net::listens_on(&endpoint, &net_opts) {
            emit(&events, Event::Port { wanted, used });
        }
        // Every public address of this network gets announced, in the
        // background, for as long as this round is on the network.
        let net_watch = net::watch_exits(&endpoint, &net_opts, home);
        let _date = (net_opts.relay != RelayChoice::Disabled).then(|| date::watch(endpoint.clone(), events.clone(), Duration::ZERO, Default::default()));
        // A ticket needs the addresses the endpoint learns once online; a code
        // is good at once, and receivers on this network find the sender by
        // asking it (see `lan`), so it is shown without waiting.
        let wait_first = record.code.is_none();
        if wait_first {
            note_if_offline(&endpoint, &net_opts, &events).await;
        }
        let gate = Gate::new(
            endpoint.id(),
            (*store).clone(),
            keys.auth_key,
            *root.as_bytes(),
            true,
            events.clone(),
            net_watch.subscribe(),
            Some((reports.clone(), endpoint.clone())),
            record.anonymous,
            closing.as_ref().map(|c| c.door.clone()),
            approvals.clone(),
        );
        let router = Router::builder(endpoint.clone()).accept(ALPN, gate.clone()).spawn();
        let _lan = record.code.is_some().then(|| lan::answer(endpoint.clone()));

        let ticket = if record.code.is_none() {
            // A ticket is only useful with an address in it; give the endpoint a
            // moment to learn its own.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while endpoint.addr().is_empty() && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let addr = endpoint.addr();
            let relay = addr.relay_urls().next().map(|u| u.to_string());
            let mut addrs: Vec<std::net::SocketAddr> = addr.ip_addrs().copied().collect();
            // The public address given by hand goes first: it is the one that
            // works from outside when the router forwards the port.
            for public in net_opts.public_addrs.iter().rev() {
                addrs.retain(|a| a != public);
                addrs.insert(0, *public);
            }
            let ticket = Ticket {
                sender: *endpoint.id().as_bytes(),
                auth_key: keys.auth_key,
                root: *root.as_bytes(),
                relay,
                addrs,
            };
            Some(ticket.encode())
        } else {
            None
        };
        emit(
            &events,
            Event::Ready {
                id: record.id.clone(),
                code: record.code.clone(),
                ticket,
                name: manifest.name.clone(),
                files: manifest.files.len() as u64,
                total: manifest.total_bytes(),
            },
        );
        if !wait_first {
            note_if_offline(&endpoint, &net_opts, &events).await;
        }

        let mut done_watch = gate.watch_done();
        let round = loop {
            // Remember who finished, so a restart does not count them twice.
            note_finished(home, &mut record, &gate)?;
            if let Some(approvals) = &approvals {
                approvals.sweep(&events);
                let (approved, denied) = approvals.given();
                if (&approved, &denied) != (&record.approved, &record.denied) {
                    (record.approved, record.denied) = (approved, denied);
                    home.save(&mut record)?;
                }
            }
            let count = record.finished_receivers.len() as u32;
            if let Some(wanted) = record.receivers_wanted {
                if count >= wanted {
                    break Some(SendOutcome::Completed { receivers: count });
                }
            }
            if let Some(closing) = &mut closing {
                if closing.look(home, &mut record, Some(&gate), &events)? {
                    break Some(SendOutcome::Expired);
                }
            }
            tokio::select! {
                _ = stop.cancelled() => break Some(SendOutcome::Stopped { receivers: count }),
                _ = turn_taken(&mut turn) => break None,
                _ = next_answer(&mut answered) => {}
                _ = Closing::wake(&mut closing) => {}
                res = done_watch.changed() => {
                    if res.is_err() {
                        break Some(SendOutcome::Stopped { receivers: count });
                    }
                }
                paths = next_add(&mut adds) => add_now!(paths, Some(&gate)),
            }
        };
        // Look once more at who finished: one may have just now.
        note_finished(home, &mut record, &gate)?;
        if matches!(round, Some(SendOutcome::Completed { .. } | SendOutcome::Expired)) {
            // Let the last receiver's final messages drain before closing.
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), router.shutdown()).await;
        drop(net_watch);
        // Let go of the port too, so the next round can take the same one.
        let _ = tokio::time::timeout(Duration::from_secs(5), endpoint.close()).await;
        match round {
            Some(outcome) => break 'rounds outcome,
            None => continue,
        }
    };
    // Offered to anyone until stopped, and someone got everything: stopping
    // ends it. Left unfinished, it would be offered again for nobody.
    let outcome = match outcome {
        SendOutcome::Stopped { .. } => {
            let receivers = record.finished_receivers.len() as u32;
            if receivers > 0 && record.receivers_wanted.is_none() {
                SendOutcome::Completed { receivers }
            } else {
                SendOutcome::Stopped { receivers }
            }
        }
        // It expired after someone got everything: it did what it was for.
        SendOutcome::Expired if !record.finished_receivers.is_empty() => {
            SendOutcome::Completed { receivers: record.finished_receivers.len() as u32 }
        }
        other => other,
    };

    if matches!(outcome, SendOutcome::Completed { .. }) {
        record.state = State::Done;
        home.save(&mut record)?;
    } else if outcome == SendOutcome::Expired {
        record.state = State::Cancelled;
        home.save(&mut record)?;
    }
    store.shutdown().await.ok();
    if record.state != State::Active {
        // The fingerprints are of no use once the transfer is over.
        let _ = tokio::fs::remove_dir_all(&record.store).await;
    }
    Ok(outcome)
}


/// Waits up to 20 s for a relay, and says so when there is none: receivers
/// on this network can still connect.
async fn note_if_offline(endpoint: &iroh::Endpoint, net_opts: &NetOptions, events: &EventTx) {
    if !net::wait_online(endpoint, net_opts, Duration::from_secs(20)).await {
        emit(events, Event::Note("no relay reachable yet; receivers on this network can still connect".into()));
    }
}