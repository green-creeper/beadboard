//! Per-repository serialized actor queue and pool for safe embedded-Dolt access.
//!
//! Embedded Dolt is single-writer per database, and even read-only `bd` invocations
//! can trigger compaction. [`RepoActor`] serializes every command for a single
//! repository in strict FIFO order on a dedicated worker thread, while
//! [`RepoActorPool`] runs distinct repositories in parallel.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use smol::channel::{Sender, bounded, unbounded};

use crate::beads::client::BdClient;
use crate::beads::types::{
    BdError, Bead, BeadDetail, CreateBeadInput, KnowledgeSnapshot, MemoryEntry, RememberInput,
    RememberResult, StatusDef, UpdateBeadInput,
};

/// Backoff configuration for transient embedded-Dolt lock errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Delay to wait after each transient lock failure before retrying.
    ///
    /// At most `delays.len()` retries are performed (so up to `1 + delays.len()`
    /// total attempts).
    pub delays: Vec<Duration>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            delays: vec![
                Duration::from_millis(500),
                Duration::from_millis(1000),
                Duration::from_millis(2000),
            ],
        }
    }
}

impl RetryPolicy {
    /// Construct a policy with explicit per-retry backoff delays.
    pub fn with_delays(delays: Vec<Duration>) -> Self {
        Self { delays }
    }

    /// Construct a policy that fails immediately without retrying.
    pub fn no_retry() -> Self {
        Self { delays: Vec::new() }
    }

    /// Maximum number of retries performed after the initial attempt.
    pub fn max_retries(&self) -> usize {
        self.delays.len()
    }
}

/// Execution backend for [`RepoActor`], implemented by [`BdClient`] and test doubles.
pub trait BdExecutor: Send + Sync + 'static {
    fn list_all(&self, repo: &Path, include_gates: bool) -> Result<Vec<Bead>, BdError>;
    fn show_detail(&self, repo: &Path, id: &str) -> Result<BeadDetail, BdError>;
    fn statuses(&self, repo: &Path) -> Result<Vec<StatusDef>, BdError>;
    fn types(&self, repo: &Path) -> Result<Vec<String>, BdError>;
    fn create(&self, repo: &Path, input: &CreateBeadInput) -> Result<String, BdError>;
    fn update(&self, repo: &Path, id: &str, input: &UpdateBeadInput) -> Result<(), BdError>;
    fn close(&self, repo: &Path, id: &str, reason: Option<&str>) -> Result<(), BdError>;
    fn reopen(&self, repo: &Path, id: &str) -> Result<(), BdError>;
    fn add_comment(&self, repo: &Path, id: &str, body: &str) -> Result<(), BdError>;
    fn add_dep(
        &self,
        repo: &Path,
        issue_id: &str,
        depends_on_id: &str,
        dep_type: Option<&str>,
    ) -> Result<(), BdError>;
    fn remove_dep(&self, repo: &Path, issue_id: &str, depends_on_id: &str) -> Result<(), BdError>;
    fn human_respond(
        &self,
        repo: &Path,
        id: &str,
        response: &str,
        close: bool,
    ) -> Result<(), BdError>;
    fn human_dismiss(&self, repo: &Path, id: &str, close: bool) -> Result<(), BdError>;
    fn delete(&self, repo: &Path, id: &str) -> Result<(), BdError>;
    fn enable_events_journal(&self, repo: &Path) -> Result<(), BdError>;
    fn list_knowledge(&self, repo: &Path) -> Result<KnowledgeSnapshot, BdError>;
    fn list_memories(&self, repo: &Path) -> Result<Vec<MemoryEntry>, BdError>;
    fn recall(&self, repo: &Path, key: &str) -> Result<Option<MemoryEntry>, BdError>;
    fn remember(&self, repo: &Path, input: &RememberInput) -> Result<RememberResult, BdError>;
    fn forget(&self, repo: &Path, key: &str) -> Result<bool, BdError>;
    fn config_get(&self, repo: &Path, key: &str) -> Result<Option<String>, BdError>;
}

impl BdExecutor for BdClient {
    fn list_all(&self, repo: &Path, include_gates: bool) -> Result<Vec<Bead>, BdError> {
        BdClient::list_all(self, repo, include_gates)
    }

    fn show_detail(&self, repo: &Path, id: &str) -> Result<BeadDetail, BdError> {
        BdClient::show_detail(self, repo, id)
    }

    fn statuses(&self, repo: &Path) -> Result<Vec<StatusDef>, BdError> {
        BdClient::statuses(self, repo)
    }

    fn types(&self, repo: &Path) -> Result<Vec<String>, BdError> {
        BdClient::types(self, repo)
    }

    fn create(&self, repo: &Path, input: &CreateBeadInput) -> Result<String, BdError> {
        BdClient::create(self, repo, input)
    }

    fn update(&self, repo: &Path, id: &str, input: &UpdateBeadInput) -> Result<(), BdError> {
        BdClient::update(self, repo, id, input)
    }

    fn close(&self, repo: &Path, id: &str, reason: Option<&str>) -> Result<(), BdError> {
        BdClient::close(self, repo, id, reason)
    }

    fn reopen(&self, repo: &Path, id: &str) -> Result<(), BdError> {
        BdClient::reopen(self, repo, id)
    }

    fn add_comment(&self, repo: &Path, id: &str, body: &str) -> Result<(), BdError> {
        BdClient::add_comment(self, repo, id, body)
    }

    fn add_dep(
        &self,
        repo: &Path,
        issue_id: &str,
        depends_on_id: &str,
        dep_type: Option<&str>,
    ) -> Result<(), BdError> {
        BdClient::add_dep(self, repo, issue_id, depends_on_id, dep_type)
    }

    fn remove_dep(&self, repo: &Path, issue_id: &str, depends_on_id: &str) -> Result<(), BdError> {
        BdClient::remove_dep(self, repo, issue_id, depends_on_id)
    }

    fn human_respond(
        &self,
        repo: &Path,
        id: &str,
        response: &str,
        close: bool,
    ) -> Result<(), BdError> {
        BdClient::human_respond(self, repo, id, response, close)
    }

    fn human_dismiss(&self, repo: &Path, id: &str, close: bool) -> Result<(), BdError> {
        BdClient::human_dismiss(self, repo, id, close)
    }

    fn delete(&self, repo: &Path, id: &str) -> Result<(), BdError> {
        BdClient::delete(self, repo, id)
    }

    fn enable_events_journal(&self, repo: &Path) -> Result<(), BdError> {
        BdClient::enable_events_journal(self, repo)
    }

    fn list_knowledge(&self, repo: &Path) -> Result<KnowledgeSnapshot, BdError> {
        BdClient::list_knowledge(self, repo)
    }

    fn list_memories(&self, repo: &Path) -> Result<Vec<MemoryEntry>, BdError> {
        BdClient::list_memories(self, repo)
    }

    fn recall(&self, repo: &Path, key: &str) -> Result<Option<MemoryEntry>, BdError> {
        BdClient::recall(self, repo, key)
    }

    fn remember(&self, repo: &Path, input: &RememberInput) -> Result<RememberResult, BdError> {
        BdClient::remember(self, repo, input)
    }

    fn forget(&self, repo: &Path, key: &str) -> Result<bool, BdError> {
        BdClient::forget(self, repo, key)
    }

    fn config_get(&self, repo: &Path, key: &str) -> Result<Option<String>, BdError> {
        BdClient::config_get(self, repo, key)
    }
}

enum RepoCommand {
    ListAll {
        include_gates: bool,
        reply: Sender<Result<Vec<Bead>, BdError>>,
    },
    ShowDetail {
        id: String,
        reply: Sender<Result<BeadDetail, BdError>>,
    },
    Statuses {
        reply: Sender<Result<Vec<StatusDef>, BdError>>,
    },
    Types {
        reply: Sender<Result<Vec<String>, BdError>>,
    },
    Create {
        input: CreateBeadInput,
        reply: Sender<Result<String, BdError>>,
    },
    Update {
        id: String,
        input: UpdateBeadInput,
        reply: Sender<Result<(), BdError>>,
    },
    Close {
        id: String,
        reason: Option<String>,
        reply: Sender<Result<(), BdError>>,
    },
    Reopen {
        id: String,
        reply: Sender<Result<(), BdError>>,
    },
    AddComment {
        id: String,
        body: String,
        reply: Sender<Result<(), BdError>>,
    },
    AddDep {
        issue_id: String,
        depends_on_id: String,
        dep_type: Option<String>,
        reply: Sender<Result<(), BdError>>,
    },
    RemoveDep {
        issue_id: String,
        depends_on_id: String,
        reply: Sender<Result<(), BdError>>,
    },
    HumanRespond {
        id: String,
        response: String,
        close: bool,
        reply: Sender<Result<(), BdError>>,
    },
    HumanDismiss {
        id: String,
        close: bool,
        reply: Sender<Result<(), BdError>>,
    },
    Delete {
        id: String,
        reply: Sender<Result<(), BdError>>,
    },
    EnableEventsJournal {
        reply: Sender<Result<(), BdError>>,
    },
    ListKnowledge {
        reply: Sender<Result<KnowledgeSnapshot, BdError>>,
    },
    ListMemories {
        reply: Sender<Result<Vec<MemoryEntry>, BdError>>,
    },
    Recall {
        key: String,
        reply: Sender<Result<Option<MemoryEntry>, BdError>>,
    },
    Remember {
        input: RememberInput,
        reply: Sender<Result<RememberResult, BdError>>,
    },
    Forget {
        key: String,
        reply: Sender<Result<bool, BdError>>,
    },
    ConfigGet {
        key: String,
        reply: Sender<Result<Option<String>, BdError>>,
    },
    ReplaceExecutor(Arc<dyn BdExecutor>),
}

/// Serialized per-repository worker executing all `bd` operations strictly in FIFO order.
///
/// Dropping a [`RepoActor`] closes its command channel and blocks until all already-queued
/// commands finish and the worker thread exits cleanly.
pub struct RepoActor {
    project_id: String,
    repo_path: PathBuf,
    client: Option<BdClient>,
    tx: Option<Sender<RepoCommand>>,
    worker: Option<JoinHandle<()>>,
}

impl RepoActor {
    /// Spawn a new actor backed by a [`BdClient`] using [`RetryPolicy::default`].
    pub fn new(
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        client: BdClient,
    ) -> Self {
        Self::with_retry_policy(project_id, repo_path, client, RetryPolicy::default())
    }

    /// Spawn a new actor backed by a [`BdClient`] with a custom [`RetryPolicy`].
    pub fn with_retry_policy(
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        client: BdClient,
        retry_policy: RetryPolicy,
    ) -> Self {
        let executor: Arc<dyn BdExecutor> = Arc::new(client.clone());
        Self::spawn(
            project_id.into(),
            repo_path.into(),
            Some(client),
            executor,
            retry_policy,
        )
    }

    /// Spawn a new actor backed by an arbitrary [`BdExecutor`] (useful for testing).
    pub fn with_executor(
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        executor: Arc<dyn BdExecutor>,
        retry_policy: RetryPolicy,
    ) -> Self {
        Self::spawn(
            project_id.into(),
            repo_path.into(),
            None,
            executor,
            retry_policy,
        )
    }

    fn spawn(
        project_id: String,
        repo_path: PathBuf,
        client: Option<BdClient>,
        executor: Arc<dyn BdExecutor>,
        retry_policy: RetryPolicy,
    ) -> Self {
        let (tx, rx) = unbounded();
        let worker_project_id = project_id.clone();
        let worker_repo_path = repo_path.clone();
        let thread_name = format!("repo-actor-{}", project_id.replace('\0', ""));

        let worker = std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                run_worker(
                    worker_project_id,
                    worker_repo_path,
                    executor,
                    retry_policy,
                    rx,
                );
            })
            .expect("failed to spawn RepoActor worker thread");

        Self {
            project_id,
            repo_path,
            client,
            tx: Some(tx),
            worker: Some(worker),
        }
    }

    /// Project identifier associated with this actor.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// Local repository path targeted by this actor.
    pub fn repo_path(&self) -> &Path {
        &self.repo_path
    }

    /// Configured [`BdClient`], if this actor was constructed with one.
    pub fn client(&self) -> Option<&BdClient> {
        self.client.as_ref()
    }

    /// Replace the active [`BdClient`] in FIFO order relative to queued commands.
    pub fn set_client(&mut self, client: BdClient) {
        let executor: Arc<dyn BdExecutor> = Arc::new(client.clone());
        self.client = Some(client);
        self.replace_executor(executor);
    }

    /// Replace the active [`BdExecutor`] in FIFO order relative to queued commands.
    pub fn replace_executor(&self, executor: Arc<dyn BdExecutor>) {
        if let Some(tx) = &self.tx
            && tx.try_send(RepoCommand::ReplaceExecutor(executor)).is_err()
        {
            tracing::warn!(
                project_id = self.project_id,
                "Failed to queue executor update: RepoActor channel is closed"
            );
        }
    }

    /// List all issues in this repository (including closed issues).
    pub fn list_all(
        &self,
        include_gates: bool,
    ) -> impl Future<Output = Result<Vec<Bead>, BdError>> + Send + 'static + use<> {
        self.send_command(move |reply| RepoCommand::ListAll {
            include_gates,
            reply,
        })
    }

    /// Fetch full issue details including comments and dependents.
    pub fn show_detail(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<BeadDetail, BdError>> + Send + 'static + use<> {
        let id = id.to_owned();
        self.send_command(move |reply| RepoCommand::ShowDetail { id, reply })
    }

    /// Discover built-in and custom issue statuses with their categories.
    pub fn statuses(
        &self,
    ) -> impl Future<Output = Result<Vec<StatusDef>, BdError>> + Send + 'static + use<> {
        self.send_command(|reply| RepoCommand::Statuses { reply })
    }

    /// Discover valid issue types (core + custom).
    pub fn types(
        &self,
    ) -> impl Future<Output = Result<Vec<String>, BdError>> + Send + 'static + use<> {
        self.send_command(|reply| RepoCommand::Types { reply })
    }

    /// Create a new bead and return its assigned ID.
    pub fn create(
        &self,
        input: CreateBeadInput,
    ) -> impl Future<Output = Result<String, BdError>> + Send + 'static + use<> {
        self.send_command(move |reply| RepoCommand::Create { input, reply })
    }

    /// Update fields on an existing bead.
    pub fn update(
        &self,
        id: &str,
        input: UpdateBeadInput,
    ) -> impl Future<Output = Result<(), BdError>> + Send + 'static + use<> {
        let id = id.to_owned();
        self.send_command(move |reply| RepoCommand::Update { id, input, reply })
    }

    /// Close a bead with an optional close reason.
    pub fn close(
        &self,
        id: &str,
        reason: Option<&str>,
    ) -> impl Future<Output = Result<(), BdError>> + Send + 'static + use<> {
        let id = id.to_owned();
        let reason = reason.map(ToOwned::to_owned);
        self.send_command(move |reply| RepoCommand::Close { id, reason, reply })
    }

    /// Reopen a closed bead.
    pub fn reopen(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<(), BdError>> + Send + 'static + use<> {
        let id = id.to_owned();
        self.send_command(move |reply| RepoCommand::Reopen { id, reply })
    }

    /// Add a comment to a bead.
    pub fn add_comment(
        &self,
        id: &str,
        body: &str,
    ) -> impl Future<Output = Result<(), BdError>> + Send + 'static + use<> {
        let id = id.to_owned();
        let body = body.to_owned();
        self.send_command(move |reply| RepoCommand::AddComment { id, body, reply })
    }

    /// Add a dependency edge (`issue_id` depends on `depends_on_id`).
    pub fn add_dep(
        &self,
        issue_id: &str,
        depends_on_id: &str,
        dep_type: Option<&str>,
    ) -> impl Future<Output = Result<(), BdError>> + Send + 'static + use<> {
        let issue_id = issue_id.to_owned();
        let depends_on_id = depends_on_id.to_owned();
        let dep_type = dep_type.map(ToOwned::to_owned);
        self.send_command(move |reply| RepoCommand::AddDep {
            issue_id,
            depends_on_id,
            dep_type,
            reply,
        })
    }

    /// Remove a dependency edge between `issue_id` and `depends_on_id`.
    pub fn remove_dep(
        &self,
        issue_id: &str,
        depends_on_id: &str,
    ) -> impl Future<Output = Result<(), BdError>> + Send + 'static + use<> {
        let issue_id = issue_id.to_owned();
        let depends_on_id = depends_on_id.to_owned();
        self.send_command(move |reply| RepoCommand::RemoveDep {
            issue_id,
            depends_on_id,
            reply,
        })
    }

    /// Respond to a `human`-labeled bead.
    pub fn human_respond(
        &self,
        id: &str,
        response: &str,
        close: bool,
    ) -> impl Future<Output = Result<(), BdError>> + Send + 'static + use<> {
        let id = id.to_owned();
        let response = response.to_owned();
        self.send_command(move |reply| RepoCommand::HumanRespond {
            id,
            response,
            close,
            reply,
        })
    }

    /// Dismiss a `human`-labeled bead.
    pub fn human_dismiss(
        &self,
        id: &str,
        close: bool,
    ) -> impl Future<Output = Result<(), BdError>> + Send + 'static + use<> {
        let id = id.to_owned();
        self.send_command(move |reply| RepoCommand::HumanDismiss { id, close, reply })
    }

    /// Permanently delete a bead.
    pub fn delete(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<(), BdError>> + Send + 'static + use<> {
        let id = id.to_owned();
        self.send_command(move |reply| RepoCommand::Delete { id, reply })
    }

    /// Enable the durable events journal for this repository.
    pub fn enable_events_journal(
        &self,
    ) -> impl Future<Output = Result<(), BdError>> + Send + 'static + use<> {
        self.send_command(|reply| RepoCommand::EnableEventsJournal { reply })
    }

    /// Fetch both persistent memories and raw KV entries in a single `bd kv list` call.
    pub fn list_knowledge(
        &self,
    ) -> impl Future<Output = Result<KnowledgeSnapshot, BdError>> + Send + 'static + use<> {
        self.send_command(|reply| RepoCommand::ListKnowledge { reply })
    }

    /// List all persistent memories sorted by key.
    pub fn list_memories(
        &self,
    ) -> impl Future<Output = Result<Vec<MemoryEntry>, BdError>> + Send + 'static + use<> {
        self.send_command(|reply| RepoCommand::ListMemories { reply })
    }

    /// Recall a single persistent memory by key.
    pub fn recall(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<Option<MemoryEntry>, BdError>> + Send + 'static + use<> {
        let key = key.to_owned();
        self.send_command(move |reply| RepoCommand::Recall { key, reply })
    }

    /// Write or update a persistent memory via `bd remember`.
    pub fn remember(
        &self,
        input: RememberInput,
    ) -> impl Future<Output = Result<RememberResult, BdError>> + Send + 'static + use<> {
        self.send_command(move |reply| RepoCommand::Remember { input, reply })
    }

    /// Delete a persistent memory by key.
    pub fn forget(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<bool, BdError>> + Send + 'static + use<> {
        let key = key.to_owned();
        self.send_command(move |reply| RepoCommand::Forget { key, reply })
    }

    /// Read a configuration value via `bd config get`.
    pub fn config_get(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<Option<String>, BdError>> + Send + 'static + use<> {
        let key = key.to_owned();
        self.send_command(move |reply| RepoCommand::ConfigGet { key, reply })
    }

    /// Enqueue a command synchronously and return a `'static` future awaiting its reply.
    fn send_command<T, F>(
        &self,
        make_cmd: F,
    ) -> impl Future<Output = Result<T, BdError>> + Send + 'static + use<T, F>
    where
        T: Send + 'static,
        F: FnOnce(Sender<Result<T, BdError>>) -> RepoCommand,
    {
        let (reply_tx, reply_rx) = bounded(1);
        let send_result = match &self.tx {
            Some(tx) => tx
                .try_send(make_cmd(reply_tx))
                .map_err(|_| BdError::Io(format!("repo actor '{}' is closed", self.project_id))),
            None => Err(BdError::Io(format!(
                "repo actor '{}' is shutting down",
                self.project_id
            ))),
        };

        async move {
            send_result?;
            reply_rx
                .recv()
                .await
                .map_err(|_| BdError::Io("repo actor worker dropped reply channel".to_owned()))?
        }
    }
}

impl Drop for RepoActor {
    fn drop(&mut self) {
        // Closing the sender lets the worker drain all already-queued commands and exit.
        drop(self.tx.take());
        if let Some(worker) = self.worker.take()
            && let Err(panic_payload) = worker.join()
        {
            tracing::error!(
                project_id = self.project_id,
                ?panic_payload,
                "RepoActor worker thread panicked during shutdown"
            );
        }
    }
}

fn run_worker(
    project_id: String,
    repo_path: PathBuf,
    mut executor: Arc<dyn BdExecutor>,
    retry_policy: RetryPolicy,
    rx: smol::channel::Receiver<RepoCommand>,
) {
    while let Ok(cmd) = rx.recv_blocking() {
        match cmd {
            RepoCommand::ListAll {
                include_gates,
                reply,
            } => {
                let res = execute_with_retry(&project_id, "list", &retry_policy, || {
                    executor.list_all(&repo_path, include_gates)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::ShowDetail { id, reply } => {
                let res = execute_with_retry(&project_id, "show", &retry_policy, || {
                    executor.show_detail(&repo_path, &id)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::Statuses { reply } => {
                let res = execute_with_retry(&project_id, "statuses", &retry_policy, || {
                    executor.statuses(&repo_path)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::Types { reply } => {
                let res = execute_with_retry(&project_id, "types", &retry_policy, || {
                    executor.types(&repo_path)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::Create { input, reply } => {
                let res = execute_with_retry(&project_id, "create", &retry_policy, || {
                    executor.create(&repo_path, &input)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::Update { id, input, reply } => {
                let res = execute_with_retry(&project_id, "update", &retry_policy, || {
                    executor.update(&repo_path, &id, &input)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::Close { id, reason, reply } => {
                let res = execute_with_retry(&project_id, "close", &retry_policy, || {
                    executor.close(&repo_path, &id, reason.as_deref())
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::Reopen { id, reply } => {
                let res = execute_with_retry(&project_id, "reopen", &retry_policy, || {
                    executor.reopen(&repo_path, &id)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::AddComment { id, body, reply } => {
                let res = execute_with_retry(&project_id, "comment", &retry_policy, || {
                    executor.add_comment(&repo_path, &id, &body)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::AddDep {
                issue_id,
                depends_on_id,
                dep_type,
                reply,
            } => {
                let res = execute_with_retry(&project_id, "dep add", &retry_policy, || {
                    executor.add_dep(&repo_path, &issue_id, &depends_on_id, dep_type.as_deref())
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::RemoveDep {
                issue_id,
                depends_on_id,
                reply,
            } => {
                let res = execute_with_retry(&project_id, "dep remove", &retry_policy, || {
                    executor.remove_dep(&repo_path, &issue_id, &depends_on_id)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::HumanRespond {
                id,
                response,
                close,
                reply,
            } => {
                let res = execute_with_retry(&project_id, "human respond", &retry_policy, || {
                    executor.human_respond(&repo_path, &id, &response, close)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::HumanDismiss { id, close, reply } => {
                let res = execute_with_retry(&project_id, "human dismiss", &retry_policy, || {
                    executor.human_dismiss(&repo_path, &id, close)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::Delete { id, reply } => {
                let res = execute_with_retry(&project_id, "delete", &retry_policy, || {
                    executor.delete(&repo_path, &id)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::EnableEventsJournal { reply } => {
                let res = execute_with_retry(&project_id, "config set", &retry_policy, || {
                    executor.enable_events_journal(&repo_path)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::ListKnowledge { reply } => {
                let res = execute_with_retry(&project_id, "kv list", &retry_policy, || {
                    executor.list_knowledge(&repo_path)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::ListMemories { reply } => {
                let res = execute_with_retry(&project_id, "memories", &retry_policy, || {
                    executor.list_memories(&repo_path)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::Recall { key, reply } => {
                let res = execute_with_retry(&project_id, "recall", &retry_policy, || {
                    executor.recall(&repo_path, &key)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::Remember { input, reply } => {
                let res = execute_with_retry(&project_id, "remember", &retry_policy, || {
                    executor.remember(&repo_path, &input)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::Forget { key, reply } => {
                let res = execute_with_retry(&project_id, "forget", &retry_policy, || {
                    executor.forget(&repo_path, &key)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::ConfigGet { key, reply } => {
                let res = execute_with_retry(&project_id, "config get", &retry_policy, || {
                    executor.config_get(&repo_path, &key)
                });
                let _ = reply.try_send(res);
            }
            RepoCommand::ReplaceExecutor(next) => {
                executor = next;
            }
        }
    }
}

fn execute_with_retry<T, F>(
    project_id: &str,
    op_name: &str,
    policy: &RetryPolicy,
    mut op: F,
) -> Result<T, BdError>
where
    F: FnMut() -> Result<T, BdError>,
{
    let mut attempt = 0;
    loop {
        match op() {
            Ok(val) => return Ok(val),
            Err(err) if err.is_transient_dolt_lock() => {
                if let Some(delay) = policy.delays.get(attempt) {
                    tracing::warn!(
                        project_id,
                        op = op_name,
                        attempt = attempt + 1,
                        max_retries = policy.delays.len(),
                        delay_ms = delay.as_millis() as u64,
                        error = %err,
                        "Transient Dolt lock detected; retrying after backoff"
                    );
                    if !delay.is_zero() {
                        std::thread::sleep(*delay);
                    }
                    attempt += 1;
                    continue;
                }
                tracing::error!(
                    project_id,
                    op = op_name,
                    attempts = attempt + 1,
                    error = %err,
                    "Transient Dolt lock persisted after exhausting retries"
                );
                return Err(err);
            }
            Err(err) => return Err(err),
        }
    }
}

/// Pool managing one serialized [`RepoActor`] per repository so different repositories
/// execute concurrently while commands for the same repository stay strictly serialized.
pub struct RepoActorPool {
    actors: HashMap<String, RepoActor>,
    bd_bin: PathBuf,
    actor: Option<String>,
    retry_policy: RetryPolicy,
}

impl Default for RepoActorPool {
    fn default() -> Self {
        Self::new()
    }
}

impl RepoActorPool {
    /// Create an empty pool targeting `bd` on `PATH` with default retry backoff.
    pub fn new() -> Self {
        Self {
            actors: HashMap::new(),
            bd_bin: PathBuf::from("bd"),
            actor: None,
            retry_policy: RetryPolicy::default(),
        }
    }

    /// Create an empty pool with explicit client configuration and retry policy.
    pub fn with_config(
        bd_bin: impl Into<PathBuf>,
        actor: Option<String>,
        retry_policy: RetryPolicy,
    ) -> Self {
        Self {
            actors: HashMap::new(),
            bd_bin: bd_bin.into(),
            actor: normalize_actor(actor),
            retry_policy,
        }
    }

    /// Return the configured `bd` binary path.
    pub fn bd_bin(&self) -> &Path {
        &self.bd_bin
    }

    /// Return the configured `BEADS_ACTOR`, if any.
    pub fn actor(&self) -> Option<&str> {
        self.actor.as_deref()
    }

    /// Return the default [`RetryPolicy`] used for newly spawned actors.
    pub fn retry_policy(&self) -> &RetryPolicy {
        &self.retry_policy
    }

    /// Ensure an actor exists for `project_id` at `repo_path`.
    ///
    /// If an actor already exists for `project_id` with a different path, it is cleanly
    /// shut down and replaced.
    pub fn ensure_repo(
        &mut self,
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
    ) -> &RepoActor {
        let project_id = project_id.into();
        let repo_path = repo_path.into();
        let needs_spawn = self
            .actors
            .get(&project_id)
            .is_none_or(|existing| existing.repo_path() != repo_path.as_path());

        if needs_spawn {
            let client = self.build_client();
            let actor = RepoActor::with_retry_policy(
                project_id.clone(),
                repo_path,
                client,
                self.retry_policy.clone(),
            );
            self.actors.insert(project_id.clone(), actor);
        }

        self.actors
            .get(&project_id)
            .expect("actor was just ensured in pool")
    }

    /// Ensure an actor backed by a custom [`BdExecutor`] exists for `project_id`.
    pub fn ensure_repo_with_executor(
        &mut self,
        project_id: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        executor: Arc<dyn BdExecutor>,
    ) -> &RepoActor {
        let project_id = project_id.into();
        let repo_path = repo_path.into();
        let actor = RepoActor::with_executor(
            project_id.clone(),
            repo_path,
            executor,
            self.retry_policy.clone(),
        );
        self.actors.insert(project_id.clone(), actor);
        self.actors
            .get(&project_id)
            .expect("actor was just inserted in pool")
    }

    /// Look up the actor for `project_id`.
    pub fn get(&self, project_id: &str) -> Option<&RepoActor> {
        self.actors.get(project_id)
    }

    /// Remove and return the actor for `project_id` (dropping it drains queued work).
    pub fn remove_repo(&mut self, project_id: &str) -> Option<RepoActor> {
        self.actors.remove(project_id)
    }

    /// List all registered project IDs in sorted order.
    pub fn list_projects(&self) -> Vec<String> {
        let mut projects: Vec<String> = self.actors.keys().cloned().collect();
        projects.sort();
        projects
    }

    /// Number of active repository actors in the pool.
    pub fn len(&self) -> usize {
        self.actors.len()
    }

    /// Returns `true` when the pool contains no repository actors.
    pub fn is_empty(&self) -> bool {
        self.actors.is_empty()
    }

    /// Update the `bd` binary path and optional `BEADS_ACTOR` for future and existing actors.
    pub fn set_client_config(&mut self, bd_bin: impl Into<PathBuf>, actor: Option<String>) {
        self.bd_bin = bd_bin.into();
        self.actor = normalize_actor(actor);
        let client = self.build_client();
        for repo_actor in self.actors.values_mut() {
            repo_actor.set_client(client.clone());
        }
    }

    fn build_client(&self) -> BdClient {
        let mut client = BdClient::with_bin(&self.bd_bin);
        client.set_actor(self.actor.clone());
        client
    }
}

fn normalize_actor(actor: Option<String>) -> Option<String> {
    actor.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    type ShowFn = dyn Fn(&Path, &str) -> Result<BeadDetail, BdError> + Send + Sync;
    type CommentFn = dyn Fn(&Path, &str, &str) -> Result<(), BdError> + Send + Sync;
    type ListFn = dyn Fn(&Path, bool) -> Result<Vec<Bead>, BdError> + Send + Sync;

    #[derive(Default)]
    struct MockExecutor {
        on_show: Option<Box<ShowFn>>,
        on_comment: Option<Box<CommentFn>>,
        on_list: Option<Box<ListFn>>,
    }

    impl MockExecutor {
        fn with_show(
            f: impl Fn(&Path, &str) -> Result<BeadDetail, BdError> + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                on_show: Some(Box::new(f)),
                ..Default::default()
            })
        }

        fn with_comment(
            f: impl Fn(&Path, &str, &str) -> Result<(), BdError> + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                on_comment: Some(Box::new(f)),
                ..Default::default()
            })
        }

        fn with_list(
            f: impl Fn(&Path, bool) -> Result<Vec<Bead>, BdError> + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                on_list: Some(Box::new(f)),
                ..Default::default()
            })
        }
    }

    impl BdExecutor for MockExecutor {
        fn list_all(&self, repo: &Path, include_gates: bool) -> Result<Vec<Bead>, BdError> {
            match &self.on_list {
                Some(f) => f(repo, include_gates),
                None => Ok(Vec::new()),
            }
        }

        fn show_detail(&self, repo: &Path, id: &str) -> Result<BeadDetail, BdError> {
            match &self.on_show {
                Some(f) => f(repo, id),
                None => Ok(BeadDetail::default()),
            }
        }

        fn statuses(&self, _repo: &Path) -> Result<Vec<StatusDef>, BdError> {
            Ok(Vec::new())
        }

        fn types(&self, _repo: &Path) -> Result<Vec<String>, BdError> {
            Ok(Vec::new())
        }

        fn create(&self, _repo: &Path, _input: &CreateBeadInput) -> Result<String, BdError> {
            Ok("test-1".to_owned())
        }

        fn update(&self, _repo: &Path, _id: &str, _input: &UpdateBeadInput) -> Result<(), BdError> {
            Ok(())
        }

        fn close(&self, _repo: &Path, _id: &str, _reason: Option<&str>) -> Result<(), BdError> {
            Ok(())
        }

        fn reopen(&self, _repo: &Path, _id: &str) -> Result<(), BdError> {
            Ok(())
        }

        fn add_comment(&self, repo: &Path, id: &str, body: &str) -> Result<(), BdError> {
            match &self.on_comment {
                Some(f) => f(repo, id, body),
                None => Ok(()),
            }
        }

        fn add_dep(
            &self,
            _repo: &Path,
            _issue_id: &str,
            _depends_on_id: &str,
            _dep_type: Option<&str>,
        ) -> Result<(), BdError> {
            Ok(())
        }

        fn remove_dep(
            &self,
            _repo: &Path,
            _issue_id: &str,
            _depends_on_id: &str,
        ) -> Result<(), BdError> {
            Ok(())
        }

        fn human_respond(
            &self,
            _repo: &Path,
            _id: &str,
            _response: &str,
            _close: bool,
        ) -> Result<(), BdError> {
            Ok(())
        }

        fn human_dismiss(&self, _repo: &Path, _id: &str, _close: bool) -> Result<(), BdError> {
            Ok(())
        }

        fn delete(&self, _repo: &Path, _id: &str) -> Result<(), BdError> {
            Ok(())
        }

        fn enable_events_journal(&self, _repo: &Path) -> Result<(), BdError> {
            Ok(())
        }

        fn list_knowledge(&self, _repo: &Path) -> Result<KnowledgeSnapshot, BdError> {
            Ok(KnowledgeSnapshot::default())
        }

        fn list_memories(&self, _repo: &Path) -> Result<Vec<MemoryEntry>, BdError> {
            Ok(Vec::new())
        }

        fn recall(&self, _repo: &Path, _key: &str) -> Result<Option<MemoryEntry>, BdError> {
            Ok(None)
        }

        fn remember(&self, _repo: &Path, input: &RememberInput) -> Result<RememberResult, BdError> {
            Ok(RememberResult {
                action: crate::beads::types::RememberAction::Remembered,
                entry: MemoryEntry {
                    key: input.key.clone().unwrap_or_else(|| "auto".to_owned()),
                    value: input.content.clone(),
                },
                warning: None,
            })
        }

        fn forget(&self, _repo: &Path, _key: &str) -> Result<bool, BdError> {
            Ok(false)
        }

        fn config_get(&self, _repo: &Path, _key: &str) -> Result<Option<String>, BdError> {
            Ok(None)
        }
    }

    fn update_max(max: &AtomicUsize, value: usize) {
        max.fetch_max(value, Ordering::SeqCst);
    }

    #[test]
    fn same_repo_requests_serialize_in_fifo_order() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let in_flight_max = Arc::new(AtomicUsize::new(0));
        let order = Arc::new(Mutex::new(Vec::new()));

        let exec_in_flight = Arc::clone(&in_flight);
        let exec_max = Arc::clone(&in_flight_max);
        let exec_order = Arc::clone(&order);

        let executor = MockExecutor::with_show(move |_repo, id| {
            let current = exec_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            update_max(&exec_max, current);
            exec_order.lock().unwrap().push(format!("start:{id}"));

            std::thread::sleep(Duration::from_millis(15));

            exec_order.lock().unwrap().push(format!("end:{id}"));
            exec_in_flight.fetch_sub(1, Ordering::SeqCst);

            let mut detail = BeadDetail::default();
            detail.issue.id = id.to_owned();
            Ok(detail)
        });

        let actor =
            RepoActor::with_executor("proj-a", "/tmp/proj-a", executor, RetryPolicy::no_retry());

        let futures: Vec<_> = (1..=5)
            .map(|i| actor.show_detail(&format!("b-{i}")))
            .collect();

        let results = smol::block_on(async move {
            let tasks: Vec<_> = futures.into_iter().map(smol::spawn).collect();
            let mut out = Vec::with_capacity(tasks.len());
            for task in tasks {
                out.push(task.await.unwrap().issue.id);
            }
            out
        });

        assert_eq!(in_flight_max.load(Ordering::SeqCst), 1);
        assert_eq!(results, vec!["b-1", "b-2", "b-3", "b-4", "b-5"]);
        assert_eq!(
            *order.lock().unwrap(),
            vec![
                "start:b-1",
                "end:b-1",
                "start:b-2",
                "end:b-2",
                "start:b-3",
                "end:b-3",
                "start:b-4",
                "end:b-4",
                "start:b-5",
                "end:b-5",
            ]
        );
    }

    #[test]
    fn cross_repo_requests_execute_in_parallel() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let in_flight_max = Arc::new(AtomicUsize::new(0));

        let make_executor = || {
            let in_flight = Arc::clone(&in_flight);
            let in_flight_max = Arc::clone(&in_flight_max);
            MockExecutor::with_list(move |_repo, _include_gates| {
                let current = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                update_max(&in_flight_max, current);

                // Wait until both repos are executing concurrently, bounded by a timeout
                // so a regression fails cleanly instead of hanging.
                let deadline = Instant::now() + Duration::from_secs(2);
                while in_flight_max.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }

                // Keep overlap visible briefly before exiting.
                std::thread::sleep(Duration::from_millis(20));
                in_flight.fetch_sub(1, Ordering::SeqCst);
                Ok(Vec::new())
            })
        };

        let mut pool = RepoActorPool::with_config("bd", None, RetryPolicy::no_retry());
        pool.ensure_repo_with_executor("repo-a", "/tmp/repo-a", make_executor());
        pool.ensure_repo_with_executor("repo-b", "/tmp/repo-b", make_executor());

        let fut_a = pool.get("repo-a").unwrap().list_all(false);
        let fut_b = pool.get("repo-b").unwrap().list_all(false);

        smol::block_on(async move {
            let task_a = smol::spawn(fut_a);
            let task_b = smol::spawn(fut_b);
            task_a.await.unwrap();
            task_b.await.unwrap();
        });

        assert!(
            in_flight_max.load(Ordering::SeqCst) >= 2,
            "expected cross-repo overlap, got max in_flight={}",
            in_flight_max.load(Ordering::SeqCst)
        );
    }

    #[test]
    fn transient_dolt_lock_retries_with_backoff_and_succeeds() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let exec_attempts = Arc::clone(&attempts);

        let executor = MockExecutor::with_list(move |_repo, _include_gates| {
            let n = exec_attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if n < 3 {
                Err(BdError::DoltLocked(format!("lock attempt {n}")))
            } else {
                Ok(vec![Bead {
                    id: "ok-1".to_owned(),
                    ..Default::default()
                }])
            }
        });

        let policy = RetryPolicy::with_delays(vec![Duration::from_millis(1); 3]);
        let actor = RepoActor::with_executor("proj", "/tmp/proj", executor, policy);

        let beads = smol::block_on(actor.list_all(false)).unwrap();
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        assert_eq!(beads.len(), 1);
        assert_eq!(beads[0].id, "ok-1");
    }

    #[test]
    fn transient_dolt_lock_stops_after_max_retries() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let exec_attempts = Arc::clone(&attempts);

        let executor = MockExecutor::with_list(move |_repo, _include_gates| {
            exec_attempts.fetch_add(1, Ordering::SeqCst);
            Err(BdError::DoltLocked("still locked".to_owned()))
        });

        let policy = RetryPolicy::with_delays(vec![Duration::from_millis(1); 3]);
        let actor = RepoActor::with_executor("proj", "/tmp/proj", executor, policy);

        let err = smol::block_on(actor.list_all(false)).unwrap_err();
        assert_eq!(err, BdError::DoltLocked("still locked".to_owned()));
        assert_eq!(attempts.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn transient_lock_in_command_failed_stderr_is_retried() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let exec_attempts = Arc::clone(&attempts);

        let executor = MockExecutor::with_comment(move |_repo, _id, _body| {
            let n = exec_attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                Err(BdError::CommandFailed {
                    command: "comment".to_owned(),
                    exit_code: Some(1),
                    stderr: "Error: database is locked by another process".to_owned(),
                })
            } else {
                Ok(())
            }
        });

        let policy = RetryPolicy::with_delays(vec![Duration::from_millis(1); 3]);
        let actor = RepoActor::with_executor("proj", "/tmp/proj", executor, policy);

        smol::block_on(actor.add_comment("b-1", "hello")).unwrap();
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn non_transient_error_fails_immediately_without_retry() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let exec_attempts = Arc::clone(&attempts);

        let executor = MockExecutor::with_list(move |_repo, _include_gates| {
            exec_attempts.fetch_add(1, Ordering::SeqCst);
            Err(BdError::CommandFailed {
                command: "list".to_owned(),
                exit_code: Some(2),
                stderr: "unknown flag --nope".to_owned(),
            })
        });

        let policy = RetryPolicy::with_delays(vec![Duration::from_millis(50); 3]);
        let actor = RepoActor::with_executor("proj", "/tmp/proj", executor, policy);

        let err = smol::block_on(actor.list_all(false)).unwrap_err();
        assert!(matches!(err, BdError::CommandFailed { .. }));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn dropping_actor_drains_queued_work_gracefully() {
        let completed = Arc::new(Mutex::new(Vec::new()));
        let exec_completed = Arc::clone(&completed);

        let executor = MockExecutor::with_comment(move |_repo, id, body| {
            std::thread::sleep(Duration::from_millis(10));
            exec_completed.lock().unwrap().push(format!("{id}:{body}"));
            Ok(())
        });

        let actor =
            RepoActor::with_executor("proj", "/tmp/proj", executor, RetryPolicy::no_retry());

        // Queue writes synchronously without awaiting their reply futures before drop.
        for i in 1..=5 {
            let _pending = actor.add_comment(&format!("b-{i}"), &format!("msg-{i}"));
        }

        drop(actor);

        assert_eq!(
            *completed.lock().unwrap(),
            vec![
                "b-1:msg-1",
                "b-2:msg-2",
                "b-3:msg-3",
                "b-4:msg-4",
                "b-5:msg-5",
            ]
        );
    }

    #[test]
    fn pool_manages_projects_and_client_config() {
        let mut pool = RepoActorPool::new();
        assert!(pool.is_empty());

        pool.ensure_repo("zeta", "/tmp/zeta");
        pool.ensure_repo("alpha", "/tmp/alpha");
        pool.ensure_repo("alpha", "/tmp/alpha");

        assert_eq!(pool.len(), 2);
        assert_eq!(pool.list_projects(), vec!["alpha", "zeta"]);
        assert_eq!(
            pool.get("alpha").unwrap().repo_path(),
            Path::new("/tmp/alpha")
        );
        assert_eq!(
            pool.get("alpha").unwrap().client().unwrap().bd_bin(),
            Path::new("bd")
        );

        pool.set_client_config("/opt/homebrew/bin/bd", Some("  andrii  ".to_owned()));
        assert_eq!(pool.bd_bin(), Path::new("/opt/homebrew/bin/bd"));
        assert_eq!(pool.actor(), Some("andrii"));
        assert_eq!(
            pool.get("alpha").unwrap().client().unwrap().bd_bin(),
            Path::new("/opt/homebrew/bin/bd")
        );
        assert_eq!(
            pool.get("alpha").unwrap().client().unwrap().actor(),
            Some("andrii")
        );

        let removed = pool.remove_repo("zeta");
        assert!(removed.is_some());
        assert_eq!(pool.list_projects(), vec!["alpha"]);
        assert!(pool.get("zeta").is_none());
    }

    #[test]
    fn default_retry_policy_matches_spec() {
        let policy = RetryPolicy::default();
        assert_eq!(
            policy.delays,
            vec![
                Duration::from_millis(500),
                Duration::from_millis(1000),
                Duration::from_millis(2000),
            ]
        );
        assert_eq!(policy.max_retries(), 3);
    }
}
