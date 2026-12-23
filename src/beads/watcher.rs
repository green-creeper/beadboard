//! Live `bd events tail --follow --json` watcher and global subprocess registry.
//!
//! Each watched repository gets a dedicated [`EventsWatcher`] that streams JSONL
//! journal events from `bd events tail`, tracks the latest sequence checkpoint,
//! recovers from journal truncation, and falls back gracefully to periodic
//! polling when the durable events journal is disabled.
//!
//! All spawned watcher subprocesses are tracked by [`ProcessRegistry`] (defaulting
//! to [`ProcessRegistry::global`]) so application exit terminates every child
//! cleanly with zero orphans.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;
use smol::channel::Sender;

use crate::beads::types::{EventsTruncationError, JournalEvent};

const TRUNCATION_CODE: &str = "events_journal_truncated";
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(15);
const DEFAULT_PERIODIC_SYNC_INTERVAL: Duration = Duration::from_secs(180);
const DEFAULT_RECONNECT_DELAY: Duration = Duration::from_secs(2);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(15);
const CLEANUP_GRACE_PERIOD: Duration = Duration::from_millis(500);
const CLEANUP_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Thread-safe registry tracking active `bd events tail` child process PIDs.
///
/// Use [`ProcessRegistry::global`] in production so `main.rs` can call
/// [`ProcessRegistry::terminate_all`] on application exit to guarantee zero
/// orphaned subprocesses. Local instances also invoke [`Self::terminate_all`] on drop.
#[derive(Debug, Default)]
pub struct ProcessRegistry {
    pids: Mutex<HashMap<String, HashSet<u32>>>,
}

impl ProcessRegistry {
    /// Return the process-wide global registry singleton.
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<ProcessRegistry> = OnceLock::new();
        GLOBAL.get_or_init(ProcessRegistry::new)
    }

    /// Create an isolated registry instance (useful for testing).
    pub fn new() -> Self {
        Self {
            pids: Mutex::new(HashMap::new()),
        }
    }

    /// Record a spawned child process PID under `key`.
    ///
    /// Multiple PIDs can coexist under the same key so a replacement watcher
    /// registering before its predecessor unregisters never drops the old PID.
    pub fn register(&self, key: impl Into<String>, pid: u32) {
        let key = key.into();
        let mut map = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(key).or_default().insert(pid);
    }

    /// Remove `pid` from `key`, deleting the key entry once its set is empty.
    pub fn unregister(&self, key: &str, pid: u32) {
        let mut map = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pids) = map.get_mut(key) {
            pids.remove(&pid);
            if pids.is_empty() {
                map.remove(key);
            }
        }
    }

    /// Return a PID currently registered under `key` (the highest if multiple overlap).
    pub fn get(&self, key: &str) -> Option<u32> {
        let map = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        map.get(key).and_then(|pids| pids.iter().max().copied())
    }

    /// Number of currently tracked child processes across all keys.
    pub fn len(&self) -> usize {
        let map = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        map.values().map(HashSet::len).sum()
    }

    /// Returns `true` when no child processes are currently registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drain all registered PIDs and terminate each child process cleanly.
    pub fn terminate_all(&self) {
        let entries: Vec<(String, HashSet<u32>)> = {
            let mut map = self.pids.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().collect()
        };

        for (key, pids) in entries {
            for pid in pids {
                tracing::debug!(key, pid, "Terminating tracked watcher subprocess");
                terminate_pid(pid);
            }
        }
    }
}

impl Drop for ProcessRegistry {
    fn drop(&mut self) {
        self.terminate_all();
    }
}

#[derive(Clone)]
enum RegistryHandle {
    Global,
    Custom(Arc<ProcessRegistry>),
}

impl RegistryHandle {
    fn get(&self) -> &ProcessRegistry {
        match self {
            Self::Global => ProcessRegistry::global(),
            Self::Custom(reg) => reg.as_ref(),
        }
    }
}

/// Send SIGTERM on Unix (or kill via `taskkill` on Windows) without a `libc` dependency.
fn terminate_pid(pid: u32) {
    if pid == 0 {
        return;
    }

    #[cfg(unix)]
    {
        match Command::new("/bin/kill")
            .args(["-TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Ok(status) => {
                if !status.success() {
                    tracing::debug!(
                        pid,
                        ?status,
                        "SIGTERM returned non-zero (process may already have exited)"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(pid, error = %err, "Failed to invoke /bin/kill -TERM");
            }
        }
    }

    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Health state reported for a watched repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoHealth {
    /// Actively streaming from `bd events tail --follow --json`.
    Live,
    /// Falling back to periodic full reloads (e.g., events journal disabled).
    Polling { reason: Option<String> },
    /// A full sync/reload is in progress.
    Syncing,
    /// Watcher encountered an error.
    Error(String),
}

/// Reason a consumer should perform a full repository reload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReloadReason {
    /// `--since` fell behind the journal retention floor.
    Truncated {
        floor: Option<u64>,
        head: Option<u64>,
    },
    /// Scheduled periodic sync to catch out-of-band `bd dolt pull` updates.
    PeriodicSync,
    /// Polling fallback interval elapsed.
    PollingTick,
    /// Live tail stream reconnected after an unexpected exit.
    Reconnected,
}

/// Events emitted by [`EventsWatcher`] to the application store/UI layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatcherEvent {
    /// Repository streaming health transitioned.
    HealthChanged {
        project_id: String,
        health: RepoHealth,
    },
    /// A single mutation record was read from the events journal.
    JournalEvent {
        project_id: String,
        event: Box<JournalEvent>,
    },
    /// Consumer should trigger a full `bd list` reload.
    NeedsFullReload {
        project_id: String,
        reason: ReloadReason,
    },
}

/// Decoded JSONL line emitted by `bd events tail --follow --json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TailRecord {
    Event(Box<JournalEvent>),
    Truncated(EventsTruncationError),
}

/// Parse one line from `bd events tail --follow --json`.
///
/// Blank lines are ignored silently. Malformed or unrecognized lines are logged
/// at `warn` level and return `None` without panicking.
pub fn parse_tail_line(line: &str) -> Option<TailRecord> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let value: Value = match serde_json::from_str(trimmed) {
        Ok(val) => val,
        Err(err) => {
            tracing::warn!(error = %err, line = trimmed, "Ignoring malformed bd events tail line");
            return None;
        }
    };

    if let Some(trunc) = parse_truncation_value(&value) {
        return Some(TailRecord::Truncated(trunc));
    }

    match serde_json::from_value::<JournalEvent>(value) {
        Ok(mut event) => {
            if let Some(issue) = event.issue.as_mut() {
                issue.normalize_parent();
            }
            Some(TailRecord::Event(Box::new(event)))
        }
        Err(err) => {
            tracing::warn!(
                error = %err,
                line = trimmed,
                "Ignoring unrecognized bd events tail JSON record"
            );
            None
        }
    }
}

fn parse_truncation_value(value: &Value) -> Option<EventsTruncationError> {
    let obj = value.as_object()?;

    // Direct format: {"code":"events_journal_truncated","since":N,"floor":F,"head":H}
    if obj.get("code").and_then(Value::as_str) == Some(TRUNCATION_CODE) {
        return Some(decode_truncation_object(value, obj));
    }

    // Envelope format: {"ok":false,"error":{"code":"events_journal_truncated",...}}
    if let Some(err_val) = obj.get("error")
        && let Some(err_obj) = err_val.as_object()
        && err_obj.get("code").and_then(Value::as_str) == Some(TRUNCATION_CODE)
    {
        return Some(decode_truncation_object(err_val, err_obj));
    }

    None
}

fn decode_truncation_object(
    value: &Value,
    obj: &serde_json::Map<String, Value>,
) -> EventsTruncationError {
    if let Ok(trunc) = serde_json::from_value::<EventsTruncationError>(value.clone()) {
        return trunc;
    }

    EventsTruncationError {
        code: TRUNCATION_CODE.to_owned(),
        error: obj
            .get("error")
            .or_else(|| obj.get("message"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        floor: obj.get("floor").and_then(Value::as_u64).unwrap_or(0),
        head: obj.get("head").and_then(Value::as_u64).unwrap_or(0),
        since: obj.get("since").and_then(Value::as_u64).unwrap_or(0),
    }
}

/// Build the argument vector for `bd -C <repo> --readonly events tail --follow --json --since=<seq>`.
pub fn build_tail_args(repo: &Path, since: u64, exit_on_stdin_eof: bool) -> Vec<OsString> {
    let mut args = Vec::with_capacity(9);
    args.push(OsString::from("-C"));
    args.push(repo.as_os_str().to_os_string());
    args.push(OsString::from("--readonly"));
    args.push(OsString::from("events"));
    args.push(OsString::from("tail"));
    args.push(OsString::from("--follow"));
    args.push(OsString::from("--json"));
    if exit_on_stdin_eof {
        args.push(OsString::from("--exit-on-stdin-eof"));
    }
    args.push(OsString::from(format!("--since={since}")));
    args
}

/// Configuration for [`EventsWatcher`].
#[derive(Clone, Debug)]
pub struct WatcherConfig {
    /// Interval between [`ReloadReason::PollingTick`] events when polling fallback is active.
    pub poll_interval: Duration,
    /// Interval between [`ReloadReason::PeriodicSync`] events while live streaming.
    pub periodic_sync_interval: Duration,
    /// Initial backoff delay before restarting a terminated `bd events tail` process.
    pub reconnect_delay: Duration,
    /// Initial `--since` sequence checkpoint passed to `bd events tail`.
    pub initial_since: u64,
    /// Path to the `bd` CLI binary (or mock executable in tests).
    pub bd_bin: PathBuf,
    /// Pass `--exit-on-stdin-eof` and keep stdin piped for crash-safe cleanup.
    pub exit_on_stdin_eof: bool,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            poll_interval: DEFAULT_POLL_INTERVAL,
            periodic_sync_interval: DEFAULT_PERIODIC_SYNC_INTERVAL,
            reconnect_delay: DEFAULT_RECONNECT_DELAY,
            initial_since: 0,
            bd_bin: PathBuf::from("bd"),
            exit_on_stdin_eof: true,
        }
    }
}

struct ShutdownSignal {
    stopped: Mutex<bool>,
    cvar: Condvar,
    active_pid: AtomicU32,
}

impl ShutdownSignal {
    fn new() -> Self {
        Self {
            stopped: Mutex::new(false),
            cvar: Condvar::new(),
            active_pid: AtomicU32::new(0),
        }
    }

    fn is_stopped(&self) -> bool {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait_timeout(&self, duration: Duration) -> bool {
        let guard = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        if *guard {
            return true;
        }
        let (guard, _) = self
            .cvar
            .wait_timeout_while(guard, duration, |stopped| !*stopped)
            .unwrap_or_else(|e| e.into_inner());
        *guard
    }

    fn set_active_pid(&self, pid: u32) {
        self.active_pid.store(pid, Ordering::SeqCst);
    }

    fn clear_active_pid(&self, pid: u32) {
        let _ = self
            .active_pid
            .compare_exchange(pid, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn request_stop(&self) {
        {
            let mut stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            self.cvar.notify_all();
        }
        let pid = self.active_pid.load(Ordering::SeqCst);
        if pid != 0 {
            terminate_pid(pid);
        }
    }
}

/// Background watcher streaming `bd events tail --follow --json` for a single repository.
pub struct EventsWatcher {
    project_id: String,
    repo_path: PathBuf,
    checkpoint: Arc<AtomicU64>,
    shutdown: Arc<ShutdownSignal>,
    manager: Option<JoinHandle<()>>,
    sync_timer: Option<JoinHandle<()>>,
}

impl EventsWatcher {
    /// Start watching `repo_path`, registering child PIDs in [`ProcessRegistry::global`].
    pub fn start(
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        config: WatcherConfig,
        tx: Sender<WatcherEvent>,
    ) -> Self {
        Self::start_internal(
            project_id.into(),
            repo_path.into(),
            config,
            tx,
            RegistryHandle::Global,
        )
    }

    /// Start watching `repo_path`, registering child PIDs in a caller-provided registry.
    pub fn start_with_registry(
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        config: WatcherConfig,
        tx: Sender<WatcherEvent>,
        registry: Arc<ProcessRegistry>,
    ) -> Self {
        Self::start_internal(
            project_id.into(),
            repo_path.into(),
            config,
            tx,
            RegistryHandle::Custom(registry),
        )
    }

    fn start_internal(
        project_id: String,
        repo_path: PathBuf,
        config: WatcherConfig,
        tx: Sender<WatcherEvent>,
        registry: RegistryHandle,
    ) -> Self {
        let checkpoint = Arc::new(AtomicU64::new(config.initial_since));
        let shutdown = Arc::new(ShutdownSignal::new());
        let in_polling_mode = Arc::new(AtomicBool::new(false));

        let sync_timer = if !config.periodic_sync_interval.is_zero() {
            let sync_project_id = project_id.clone();
            let sync_interval = config.periodic_sync_interval;
            let sync_shutdown = Arc::clone(&shutdown);
            let sync_polling = Arc::clone(&in_polling_mode);
            let sync_tx = tx.clone();
            let thread_name = format!("events-sync-{}", project_id.replace('\0', ""));
            Some(
                std::thread::Builder::new()
                    .name(thread_name)
                    .spawn(move || {
                        run_periodic_sync_loop(
                            sync_project_id,
                            sync_interval,
                            sync_shutdown,
                            sync_polling,
                            sync_tx,
                        );
                    })
                    .expect("failed to spawn EventsWatcher periodic sync thread"),
            )
        } else {
            None
        };

        let mgr_project_id = project_id.clone();
        let mgr_repo_path = repo_path.clone();
        let mgr_checkpoint = Arc::clone(&checkpoint);
        let mgr_shutdown = Arc::clone(&shutdown);
        let thread_name = format!("events-watcher-{}", project_id.replace('\0', ""));

        let manager = std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                run_watcher_loop(
                    mgr_project_id,
                    mgr_repo_path,
                    config,
                    tx,
                    registry,
                    mgr_checkpoint,
                    mgr_shutdown,
                    in_polling_mode,
                );
            })
            .expect("failed to spawn EventsWatcher manager thread");

        Self {
            project_id,
            repo_path,
            checkpoint,
            shutdown,
            manager: Some(manager),
            sync_timer,
        }
    }

    /// Project identifier associated with this watcher.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// Repository path being watched.
    pub fn repo_path(&self) -> &Path {
        &self.repo_path
    }

    /// Highest journal sequence checkpoint observed (or reset value after truncation).
    pub fn checkpoint(&self) -> u64 {
        self.checkpoint.load(Ordering::SeqCst)
    }

    /// Override the sequence checkpoint used on the next tail reconnection.
    pub fn set_checkpoint(&self, seq: u64) {
        self.checkpoint.store(seq, Ordering::SeqCst);
    }

    /// Signal shutdown, terminate any running child process, unregister it, and join threads.
    pub fn stop(&mut self) {
        self.shutdown.request_stop();

        if let Some(manager) = self.manager.take()
            && let Err(panic_payload) = manager.join()
        {
            tracing::error!(
                project_id = self.project_id,
                ?panic_payload,
                "EventsWatcher manager thread panicked during shutdown"
            );
        }

        if let Some(sync_timer) = self.sync_timer.take()
            && let Err(panic_payload) = sync_timer.join()
        {
            tracing::error!(
                project_id = self.project_id,
                ?panic_payload,
                "EventsWatcher sync timer thread panicked during shutdown"
            );
        }
    }
}

impl Drop for EventsWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn emit(tx: &Sender<WatcherEvent>, event: WatcherEvent) -> bool {
    tx.send_blocking(event).is_ok()
}

fn run_periodic_sync_loop(
    project_id: String,
    interval: Duration,
    shutdown: Arc<ShutdownSignal>,
    in_polling_mode: Arc<AtomicBool>,
    tx: Sender<WatcherEvent>,
) {
    while !shutdown.wait_timeout(interval) {
        if in_polling_mode.load(Ordering::SeqCst) {
            continue;
        }
        if !emit(
            &tx,
            WatcherEvent::NeedsFullReload {
                project_id: project_id.clone(),
                reason: ReloadReason::PeriodicSync,
            },
        ) {
            break;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_watcher_loop(
    project_id: String,
    repo_path: PathBuf,
    config: WatcherConfig,
    tx: Sender<WatcherEvent>,
    registry: RegistryHandle,
    checkpoint: Arc<AtomicU64>,
    shutdown: Arc<ShutdownSignal>,
    in_polling_mode: Arc<AtomicBool>,
) {
    let mut had_connected = false;
    let mut reconnect_backoff = config.reconnect_delay;

    while !shutdown.is_stopped() {
        let since = checkpoint.load(Ordering::SeqCst);
        let args = build_tail_args(&repo_path, since, config.exit_on_stdin_eof);

        let mut cmd = Command::new(&config.bd_bin);
        cmd.args(&args)
            .env("NO_COLOR", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if config.exit_on_stdin_eof {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                let msg = format!("failed to spawn {}: {err}", config.bd_bin.display());
                tracing::warn!(project_id, error = %msg, "EventsWatcher spawn failed");
                if !emit(
                    &tx,
                    WatcherEvent::HealthChanged {
                        project_id: project_id.clone(),
                        health: RepoHealth::Error(msg),
                    },
                ) {
                    break;
                }
                if shutdown.wait_timeout(reconnect_backoff) {
                    break;
                }
                reconnect_backoff = (reconnect_backoff * 2).min(MAX_RECONNECT_DELAY);
                continue;
            }
        };

        let pid = child.id();
        registry.get().register(project_id.clone(), pid);
        shutdown.set_active_pid(pid);

        // If stop() raced right before registration, terminate and reap immediately.
        if shutdown.is_stopped() {
            cleanup_child(&mut child, &project_id, pid, &registry, &shutdown, true);
            break;
        }

        let stdin_guard = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let stderr_lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let stderr_trunc = Arc::new(Mutex::new(None::<EventsTruncationError>));
        let journal_disabled = Arc::new(AtomicBool::new(false));
        let stderr_handle = stderr.map(|pipe| {
            let lines_buf = Arc::clone(&stderr_lines);
            let trunc_buf = Arc::clone(&stderr_trunc);
            let disabled_flag = Arc::clone(&journal_disabled);
            let stderr_shutdown = Arc::clone(&shutdown);
            let pid_label = project_id.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(val) = serde_json::from_str::<Value>(trimmed)
                        && let Some(trunc) = parse_truncation_value(&val)
                    {
                        *trunc_buf.lock().unwrap_or_else(|e| e.into_inner()) = Some(trunc);
                    }
                    tracing::debug!(
                        project_id = pid_label,
                        stderr = trimmed,
                        "bd events tail stderr"
                    );
                    {
                        let mut buf = lines_buf.lock().unwrap_or_else(|e| e.into_inner());
                        if buf.len() < 32 {
                            buf.push(trimmed.to_owned());
                        }
                    }
                    if is_journal_disabled_message(trimmed)
                        && !disabled_flag.swap(true, Ordering::SeqCst)
                        && stderr_shutdown.active_pid.load(Ordering::SeqCst) == pid
                    {
                        terminate_pid(pid);
                    }
                }
            })
        });

        let mut receiver_closed = false;
        if !emit(
            &tx,
            WatcherEvent::HealthChanged {
                project_id: project_id.clone(),
                health: RepoHealth::Live,
            },
        ) {
            receiver_closed = true;
        } else if had_connected {
            receiver_closed = !emit(
                &tx,
                WatcherEvent::NeedsFullReload {
                    project_id: project_id.clone(),
                    reason: ReloadReason::Reconnected,
                },
            );
        }
        had_connected = true;

        let mut saw_truncation = false;
        let mut saw_events = false;

        if !receiver_closed && let Some(stdout_pipe) = stdout {
            let reader = BufReader::new(stdout_pipe);
            for line_res in reader.lines() {
                let line = match line_res {
                    Ok(line) => line,
                    Err(err) => {
                        if !shutdown.is_stopped() {
                            tracing::warn!(
                                project_id,
                                error = %err,
                                "Error reading bd events tail stdout"
                            );
                        }
                        break;
                    }
                };

                if shutdown.is_stopped() {
                    break;
                }

                match parse_tail_line(&line) {
                    Some(TailRecord::Event(event)) => {
                        saw_events = true;
                        reconnect_backoff = config.reconnect_delay;
                        let current = checkpoint.load(Ordering::SeqCst);
                        if event.seq > current {
                            checkpoint.store(event.seq, Ordering::SeqCst);
                        }
                        if !emit(
                            &tx,
                            WatcherEvent::JournalEvent {
                                project_id: project_id.clone(),
                                event,
                            },
                        ) {
                            receiver_closed = true;
                            break;
                        }
                    }
                    Some(TailRecord::Truncated(trunc)) => {
                        saw_truncation = true;
                        let reset_to = trunc.floor.saturating_sub(1);
                        checkpoint.store(reset_to, Ordering::SeqCst);
                        tracing::warn!(
                            project_id,
                            since = trunc.since,
                            floor = trunc.floor,
                            head = trunc.head,
                            reset_to,
                            "Events journal truncated; requesting full reload"
                        );
                        if !emit(
                            &tx,
                            WatcherEvent::NeedsFullReload {
                                project_id: project_id.clone(),
                                reason: ReloadReason::Truncated {
                                    floor: Some(trunc.floor),
                                    head: Some(trunc.head),
                                },
                            },
                        ) {
                            receiver_closed = true;
                        }
                        break;
                    }
                    None => {}
                }
            }
        }

        // Drop stdin first so --exit-on-stdin-eof triggers cleanly alongside termination.
        drop(stdin_guard);
        let force_terminate = shutdown.is_stopped()
            || receiver_closed
            || saw_truncation
            || journal_disabled.load(Ordering::SeqCst);
        let exit_status = cleanup_child(
            &mut child,
            &project_id,
            pid,
            &registry,
            &shutdown,
            force_terminate,
        );

        if let Some(handle) = stderr_handle {
            let _ = handle.join();
        }

        if shutdown.is_stopped() || receiver_closed {
            break;
        }

        if !saw_truncation
            && let Some(trunc) = stderr_trunc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        {
            saw_truncation = true;
            let reset_to = trunc.floor.saturating_sub(1);
            checkpoint.store(reset_to, Ordering::SeqCst);
            tracing::warn!(
                project_id,
                since = trunc.since,
                floor = trunc.floor,
                head = trunc.head,
                reset_to,
                "Events journal truncated (stderr); requesting full reload"
            );
            if !emit(
                &tx,
                WatcherEvent::NeedsFullReload {
                    project_id: project_id.clone(),
                    reason: ReloadReason::Truncated {
                        floor: Some(trunc.floor),
                        head: Some(trunc.head),
                    },
                },
            ) {
                break;
            }
        }

        if saw_truncation {
            // Avoid an immediate re-emit of `Reconnected` right after `Truncated`.
            had_connected = false;
            if shutdown.wait_timeout(config.reconnect_delay) {
                break;
            }
            continue;
        }

        let stderr_text = stderr_lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .join("\n");

        if journal_disabled.load(Ordering::SeqCst) || is_journal_disabled_message(&stderr_text) {
            tracing::info!(
                project_id,
                reason = %stderr_text,
                "Events journal unavailable; falling back to polling mode"
            );
            in_polling_mode.store(true, Ordering::SeqCst);
            let reason = if stderr_text.is_empty() {
                None
            } else {
                Some(stderr_text)
            };
            run_polling_loop(&project_id, config.poll_interval, reason, &shutdown, &tx);
            break;
        }

        if !saw_events {
            let detail = if !stderr_text.is_empty() {
                stderr_text
            } else {
                format!("bd events tail exited ({exit_status})")
            };
            tracing::warn!(project_id, detail = %detail, "EventsWatcher stream exited");
            if !emit(
                &tx,
                WatcherEvent::HealthChanged {
                    project_id: project_id.clone(),
                    health: RepoHealth::Error(detail),
                },
            ) {
                break;
            }
        }

        if shutdown.wait_timeout(reconnect_backoff) {
            break;
        }
        reconnect_backoff = (reconnect_backoff * 2).min(MAX_RECONNECT_DELAY);
    }
}

fn cleanup_child(
    child: &mut Child,
    project_id: &str,
    pid: u32,
    registry: &RegistryHandle,
    shutdown: &ShutdownSignal,
    send_term: bool,
) -> String {
    if send_term && child.try_wait().ok().flatten().is_none() {
        terminate_pid(pid);
    }

    let deadline = std::time::Instant::now() + CLEANUP_GRACE_PERIOD;
    let status_desc = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.to_string(),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    tracing::warn!(
                        project_id,
                        pid,
                        "Child did not exit within SIGTERM grace period; escalating to SIGKILL"
                    );
                    let _ = child.kill();
                    break match child.wait() {
                        Ok(status) => status.to_string(),
                        Err(err) => format!("wait error after kill: {err}"),
                    };
                }
                std::thread::sleep(CLEANUP_POLL_INTERVAL);
            }
            Err(err) => {
                tracing::debug!(project_id, pid, error = %err, "Failed waiting on child process");
                let _ = child.kill();
                let _ = child.wait();
                break format!("wait error: {err}");
            }
        }
    };

    shutdown.clear_active_pid(pid);
    registry.get().unregister(project_id, pid);
    status_desc
}

fn run_polling_loop(
    project_id: &str,
    poll_interval: Duration,
    reason: Option<String>,
    shutdown: &ShutdownSignal,
    tx: &Sender<WatcherEvent>,
) {
    if !emit(
        tx,
        WatcherEvent::HealthChanged {
            project_id: project_id.to_owned(),
            health: RepoHealth::Polling { reason },
        },
    ) {
        return;
    }

    let interval = if poll_interval.is_zero() {
        DEFAULT_POLL_INTERVAL
    } else {
        poll_interval
    };

    while !shutdown.wait_timeout(interval) {
        if !emit(
            tx,
            WatcherEvent::NeedsFullReload {
                project_id: project_id.to_owned(),
                reason: ReloadReason::PollingTick,
            },
        ) {
            break;
        }
    }
}

fn is_journal_disabled_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "events-journal is disabled",
        "events journal is disabled",
        "events-journal disabled",
        "events journal disabled",
        "events journal not enabled",
        "events journal is not enabled",
        "journal is disabled",
        "journal disabled",
        "journal not enabled",
        "journal is not enabled",
        "unknown command \"events\"",
        "unknown subcommand \"events\"",
        "unknown subcommand \"tail\"",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
        || (lower.contains("events-journal")
            && (lower.contains("disabled") || lower.contains("false")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    use smol::channel::unbounded;

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "beadboard-watcher-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn write_mock_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
        path
    }

    #[test]
    fn parse_tail_line_valid_journal_event() {
        let line = r#"{"seq":42,"ts":"2026-12-23T09:00:00Z","op":"update","issue_id":"bb-1","actor":"andrii","issue":{"id":"bb-1","title":"Test","status":"in_progress","priority":1,"dependencies":[{"depends_on_id":"parent-child:bb-root","type":"parent-child"}]}}"#;
        let Some(TailRecord::Event(event)) = parse_tail_line(line) else {
            panic!("expected TailRecord::Event");
        };
        assert_eq!(event.seq, 42);
        assert_eq!(event.op, "update");
        assert_eq!(event.issue_id, "bb-1");
        assert_eq!(event.actor.as_deref(), Some("andrii"));
        let issue = event.issue.expect("issue payload should be present");
        assert_eq!(issue.parent.as_deref(), Some("bb-root"));
    }

    #[test]
    fn parse_tail_line_truncation_direct_and_envelope() {
        let direct = r#"{"code":"events_journal_truncated","since":5,"floor":100,"head":150}"#;
        let Some(TailRecord::Truncated(trunc)) = parse_tail_line(direct) else {
            panic!("expected TailRecord::Truncated");
        };
        assert_eq!(trunc.code, "events_journal_truncated");
        assert_eq!(trunc.since, 5);
        assert_eq!(trunc.floor, 100);
        assert_eq!(trunc.head, 150);

        let wrapped = r#"{"ok":false,"error":{"code":"events_journal_truncated","error":"pruned","since":2,"floor":10,"head":25}}"#;
        let Some(TailRecord::Truncated(trunc2)) = parse_tail_line(wrapped) else {
            panic!("expected envelope-wrapped TailRecord::Truncated");
        };
        assert_eq!(trunc2.floor, 10);
        assert_eq!(trunc2.head, 25);
        assert_eq!(trunc2.error.as_deref(), Some("pruned"));
    }

    #[test]
    fn parse_tail_line_ignores_blanks_and_malformed_noise() {
        assert_eq!(parse_tail_line(""), None);
        assert_eq!(parse_tail_line("   \t\r\n "), None);
        assert_eq!(parse_tail_line("WARN: something noisy"), None);
        assert_eq!(parse_tail_line("{not valid json"), None);
        assert_eq!(parse_tail_line(r#"{"unexpected":true}"#), None);
    }

    #[test]
    fn build_tail_args_matches_bd_contract() {
        let args: Vec<String> = build_tail_args(Path::new("/tmp/my repo"), 17, true)
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "-C",
                "/tmp/my repo",
                "--readonly",
                "events",
                "tail",
                "--follow",
                "--json",
                "--exit-on-stdin-eof",
                "--since=17",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn process_registry_register_unregister_and_terminate_all() {
        let registry = ProcessRegistry::new();
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn sleep 30");
        let pid = child.id();

        registry.register("proj-a", pid);
        assert_eq!(registry.get("proj-a"), Some(pid));
        assert_eq!(registry.len(), 1);

        // Stale PID unregister must not remove the current entry.
        registry.unregister("proj-a", pid + 999);
        assert_eq!(registry.get("proj-a"), Some(pid));

        registry.terminate_all();
        assert!(registry.is_empty());

        // Wait up to 2s to reap the terminated child and confirm it exited.
        let deadline = Instant::now() + Duration::from_secs(2);
        let status = loop {
            if let Some(status) = child.try_wait().expect("try_wait failed") {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "sleep child process was still alive after terminate_all()"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(!status.success());

        // Verify PID is no longer alive via kill -0.
        let alive = Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "expected terminated PID {pid} to be gone");
    }

    #[cfg(unix)]
    #[test]
    fn events_watcher_streams_journal_events_and_tracks_checkpoint() {
        let dir = make_temp_dir("stream");
        let marker = dir.join("ran");
        let script = write_mock_script(
            &dir,
            "mock-bd",
            &format!(
                r#"if [ -f "{marker}" ]; then
  exec sleep 5
fi
touch "{marker}"
printf '%s\n' '{{"seq":1,"ts":"2026-12-23T09:00:01Z","op":"create","issue_id":"bb-1","actor":"alice","issue":{{"id":"bb-1","title":"One","status":"open","priority":1}}}}'
printf '%s\n' '{{"seq":2,"ts":"2026-12-23T09:00:02Z","op":"update","issue_id":"bb-1","actor":"bob","issue":{{"id":"bb-1","title":"One updated","status":"in_progress","priority":1}}}}'
exit 0"#,
                marker = marker.display()
            ),
        );

        let registry = Arc::new(ProcessRegistry::new());
        let (tx, rx) = unbounded();
        let config = WatcherConfig {
            poll_interval: Duration::from_secs(60),
            periodic_sync_interval: Duration::ZERO,
            reconnect_delay: Duration::from_millis(100),
            initial_since: 0,
            bd_bin: script,
            exit_on_stdin_eof: true,
        };

        let mut watcher =
            EventsWatcher::start_with_registry("bb", &dir, config, tx, Arc::clone(&registry));

        let mut seen_seqs = Vec::new();
        let mut saw_live = false;
        let deadline = Instant::now() + Duration::from_secs(3);

        while seen_seqs.len() < 2 {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for journal events (saw {seen_seqs:?})"
            );
            if let Ok(evt) = rx.try_recv() {
                match evt {
                    WatcherEvent::HealthChanged {
                        health: RepoHealth::Live,
                        ..
                    } => saw_live = true,
                    WatcherEvent::JournalEvent { project_id, event } => {
                        assert_eq!(project_id, "bb");
                        seen_seqs.push(event.seq);
                    }
                    _ => {}
                }
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        assert!(saw_live);
        assert_eq!(seen_seqs, vec![1, 2]);
        assert_eq!(watcher.checkpoint(), 2);

        watcher.stop();
        assert!(registry.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn events_watcher_handles_truncation_and_resets_checkpoint() {
        let dir = make_temp_dir("trunc");
        let marker = dir.join("ran");
        let script = write_mock_script(
            &dir,
            "mock-bd",
            &format!(
                r#"if [ -f "{marker}" ]; then
  exec sleep 5
fi
touch "{marker}"
printf '%s\n' '{{"code":"events_journal_truncated","since":3,"floor":10,"head":25}}'
exit 1"#,
                marker = marker.display()
            ),
        );

        let registry = Arc::new(ProcessRegistry::new());
        let (tx, rx) = unbounded();
        let config = WatcherConfig {
            poll_interval: Duration::from_secs(60),
            periodic_sync_interval: Duration::ZERO,
            reconnect_delay: Duration::from_millis(200),
            initial_since: 3,
            bd_bin: script,
            exit_on_stdin_eof: true,
        };

        let mut watcher =
            EventsWatcher::start_with_registry("bb", &dir, config, tx, Arc::clone(&registry));

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_truncated = false;

        while !saw_truncated {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for NeedsFullReload(Truncated)"
            );
            if let Ok(WatcherEvent::NeedsFullReload { project_id, reason }) = rx.try_recv()
                && let ReloadReason::Truncated { floor, head } = reason
            {
                assert_eq!(project_id, "bb");
                assert_eq!(floor, Some(10));
                assert_eq!(head, Some(25));
                saw_truncated = true;
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        // Checkpoint resets to floor - 1 (9) so subsequent tail resumes without a gap error.
        assert_eq!(watcher.checkpoint(), 9);

        watcher.stop();
        assert!(registry.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn process_registry_tracks_overlapping_pids_per_key() {
        let registry = ProcessRegistry::new();
        let mut child1 = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn sleep 1");
        let mut child2 = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn sleep 2");
        let pid1 = child1.id();
        let pid2 = child2.id();

        registry.register("proj-overlap", pid1);
        registry.register("proj-overlap", pid2);
        assert_eq!(registry.len(), 2);

        registry.terminate_all();
        assert!(registry.is_empty());

        for (label, child) in [("child1", &mut child1), ("child2", &mut child2)] {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if child.try_wait().expect("try_wait failed").is_some() {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "{label} was still alive after terminate_all()"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn events_watcher_falls_back_to_polling_when_journal_disabled() {
        let dir = make_temp_dir("poll");
        // Matches real bd 1.4.0 behavior: prints disabled-journal note to stderr and stays alive.
        let script = write_mock_script(
            &dir,
            "mock-bd",
            r#"echo "note: the events journal is disabled for this workspace (enable with 'bd config set events-journal true'); any records shown were written while it was enabled, and new mutations are not being recorded" >&2
exec sleep 30"#,
        );

        let registry = Arc::new(ProcessRegistry::new());
        let (tx, rx) = unbounded();
        let config = WatcherConfig {
            poll_interval: Duration::from_millis(50),
            periodic_sync_interval: Duration::ZERO,
            reconnect_delay: Duration::from_millis(50),
            initial_since: 0,
            bd_bin: script,
            exit_on_stdin_eof: true,
        };

        let mut watcher =
            EventsWatcher::start_with_registry("bb", &dir, config, tx, Arc::clone(&registry));

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_polling_health = false;
        let mut saw_polling_tick = false;
        let mut saw_error = false;

        while !(saw_polling_health && saw_polling_tick) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for polling fallback (health={saw_polling_health}, tick={saw_polling_tick})"
            );
            if let Ok(evt) = rx.try_recv() {
                match evt {
                    WatcherEvent::HealthChanged {
                        project_id,
                        health: RepoHealth::Polling { reason },
                    } => {
                        assert_eq!(project_id, "bb");
                        assert!(reason.is_some());
                        saw_polling_health = true;
                    }
                    WatcherEvent::HealthChanged {
                        health: RepoHealth::Error(_),
                        ..
                    } => {
                        saw_error = true;
                    }
                    WatcherEvent::NeedsFullReload {
                        project_id,
                        reason: ReloadReason::PollingTick,
                    } => {
                        assert_eq!(project_id, "bb");
                        saw_polling_tick = true;
                    }
                    _ => {}
                }
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        assert!(
            !saw_error,
            "polling fallback must not emit RepoHealth::Error"
        );
        watcher.stop();
        assert!(registry.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
