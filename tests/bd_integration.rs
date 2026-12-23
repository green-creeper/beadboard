//! End-to-end integration tests exercising the real local `bd` 1.4.0 CLI against
//! isolated temporary repositories (cleaned up on drop).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::Utc;
use smol::channel::unbounded;

use beadboard::beads::actor::{RepoActorPool, RetryPolicy};
use beadboard::beads::client::BdClient;
use beadboard::beads::types::{BeadKey, CreateBeadInput, UpdateBeadInput};
use beadboard::beads::watcher::{
    EventsWatcher, ProcessRegistry, ReloadReason, RepoHealth, WatcherConfig, WatcherEvent,
};
use beadboard::config::{
    DEFAULT_SCAN_MAX_DEPTH, ProjectColor, ProjectConfig, discover_beads_repos, resolve_bd_binary,
};
use beadboard::store::UnifiedStore;

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

/// Temporary directory containing a freshly initialized git + `bd` repository.
///
/// The root directory (and everything inside it) is removed automatically on drop.
struct TempBeadsRepo {
    root: PathBuf,
    repo_path: PathBuf,
    bd_bin: PathBuf,
}

impl TempBeadsRepo {
    fn new(label: &str, prefix: &str) -> Self {
        let bd_bin = resolve_bd_binary(None)
            .expect("real `bd` binary must be installed to run bd_integration tests");

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before UNIX_EPOCH")
            .as_nanos();
        let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "beadboard-int-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let repo_path = root.join(format!("repo-{label}"));
        fs::create_dir_all(&repo_path).expect("create temp repo directory");

        run_cmd(&repo_path, Path::new("git"), &["init", "-q"]);
        run_cmd(
            &repo_path,
            Path::new("git"),
            &["config", "user.name", "Beadboard Test"],
        );
        run_cmd(
            &repo_path,
            Path::new("git"),
            &["config", "user.email", "test@beadboard.local"],
        );

        let prefix_arg = format!("--prefix={prefix}");
        run_cmd(
            &repo_path,
            &bd_bin,
            &[
                "init",
                &prefix_arg,
                "--non-interactive",
                "--skip-hooks",
                "--skip-agents",
                "--quiet",
            ],
        );

        Self {
            root,
            repo_path,
            bd_bin,
        }
    }

    fn client(&self) -> BdClient {
        BdClient::with_bin(&self.bd_bin)
    }

    fn project_config(&self, id: &str) -> ProjectConfig {
        ProjectConfig {
            id: id.to_owned(),
            name: format!("Temp {id}"),
            path: self.repo_path.clone(),
            color: ProjectColor::Indigo,
            pinned: false,
            enabled: true,
            prefix: Some("test".to_owned()),
        }
    }
}

impl Drop for TempBeadsRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn run_cmd(cwd: &Path, program: &Path, args: &[&str]) {
    let output = Command::new(program)
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap_or_else(|e| panic!("failed to execute {} {args:?}: {e}", program.display()));

    assert!(
        output.status.success(),
        "{} {args:?} failed (status: {})\nstdout:\n{}\nstderr:\n{}",
        program.display(),
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn full_bd_client_and_unified_store_lifecycle() {
    let repo = TempBeadsRepo::new("lifecycle", "test");
    let client = repo.client();
    let project_id = "test-lifecycle";

    // Discover valid statuses and types from real bd 1.4.0.
    let statuses = client.statuses(&repo.repo_path).expect("bd statuses");
    assert!(
        statuses.iter().any(|s| s.name == "open"),
        "expected 'open' status in {statuses:?}"
    );
    assert!(
        statuses.iter().any(|s| s.name == "in_progress"),
        "expected 'in_progress' status in {statuses:?}"
    );
    assert!(
        statuses.iter().any(|s| s.name == "closed"),
        "expected 'closed' status in {statuses:?}"
    );

    let types = client.types(&repo.repo_path).expect("bd types");
    assert!(
        types.iter().any(|t| t == "epic"),
        "expected 'epic' type in {types:?}"
    );
    assert!(
        types.iter().any(|t| t == "task"),
        "expected 'task' type in {types:?}"
    );

    // Create an epic (P0) and 2 child tasks where task B is blocked by task A.
    let epic_id = client
        .create(
            &repo.repo_path,
            &CreateBeadInput::new("M1 Integration Epic")
                .issue_type("epic")
                .priority(0),
        )
        .expect("create epic");

    let task_a_id = client
        .create(
            &repo.repo_path,
            &CreateBeadInput::new("Task A")
                .issue_type("task")
                .priority(1)
                .parent(&epic_id),
        )
        .expect("create task A");

    let task_b_id = client
        .create(
            &repo.repo_path,
            &CreateBeadInput::new("Task B")
                .issue_type("task")
                .priority(2)
                .parent(&epic_id),
        )
        .expect("create task B");

    client
        .add_dep(&repo.repo_path, &task_b_id, &task_a_id, Some("blocks"))
        .expect("add blocks dep");

    // Add a multi-line comment to task A and update its priority & status.
    let comment_body = "Investigating edge cases\nSecond line of comment";
    client
        .add_comment(&repo.repo_path, &task_a_id, comment_body)
        .expect("add comment");

    client
        .update(
            &repo.repo_path,
            &task_a_id,
            &UpdateBeadInput::new().priority(0).status("in_progress"),
        )
        .expect("update task A to P0 in_progress");

    // Verify show_detail includes updated fields, comments, parent, and dependents.
    let detail_a = client
        .show_detail(&repo.repo_path, &task_a_id)
        .expect("show_detail task A");
    assert_eq!(detail_a.issue.id, task_a_id);
    assert_eq!(detail_a.issue.priority, 0);
    assert_eq!(detail_a.issue.status, "in_progress");
    assert_eq!(detail_a.issue.parent.as_deref(), Some(epic_id.as_str()));
    assert!(
        detail_a
            .comments
            .iter()
            .any(|c| c.body.trim() == comment_body),
        "expected comment body in {:?}",
        detail_a.comments
    );
    assert!(
        detail_a
            .dependents
            .iter()
            .any(|d| d.id == task_b_id && d.dep_type == "blocks"),
        "expected task B as blocks dependent in {:?}",
        detail_a.dependents
    );

    // Return task A to open so GraphIndex reports it as ready (Active & unblocked).
    client
        .update(
            &repo.repo_path,
            &task_a_id,
            &UpdateBeadInput::new().status("open"),
        )
        .expect("update task A back to open");

    // Verify list_all returns all 3 beads and load into UnifiedStore.
    let beads = client.list_all(&repo.repo_path, false).expect("list_all");
    assert_eq!(beads.len(), 3, "expected 3 beads, got {beads:?}");

    let mut store = UnifiedStore::new();
    let cfg = repo.project_config(project_id);
    store.upsert_project_snapshot(
        cfg.clone(),
        beads,
        statuses.clone(),
        types.clone(),
        Utc::now(),
    );

    let epic_key = BeadKey::new(project_id, &epic_id);
    let key_a = BeadKey::new(project_id, &task_a_id);
    let key_b = BeadKey::new(project_id, &task_b_id);

    let epic_state = store.get_computed(&epic_key).expect("epic computed state");
    assert_eq!(epic_state.epic_progress, Some((0, 2)));

    let state_a = store.get_computed(&key_a).expect("task A computed state");
    assert!(state_a.is_ready, "expected task A ready, got {state_a:?}");
    assert!(!state_a.is_blocked);

    let state_b = store.get_computed(&key_b).expect("task B computed state");
    assert!(
        state_b.is_blocked,
        "expected task B blocked, got {state_b:?}"
    );
    assert!(!state_b.is_ready);
    assert!(
        state_b.unmet_blockers.contains(&key_a),
        "expected task A in unmet_blockers: {:?}",
        state_b.unmet_blockers
    );

    // Close task A, reload into UnifiedStore, and verify task B unblocks & epic progress advances.
    client
        .close(&repo.repo_path, &task_a_id, Some("Completed task A"))
        .expect("close task A");

    let reloaded = client
        .list_all(&repo.repo_path, false)
        .expect("list_all after close");
    store.upsert_project_snapshot(cfg, reloaded, statuses, types, Utc::now());

    let epic_after = store
        .get_computed(&epic_key)
        .expect("epic computed state after close");
    assert_eq!(epic_after.epic_progress, Some((1, 2)));

    let state_b_after = store
        .get_computed(&key_b)
        .expect("task B computed state after close");
    assert!(
        state_b_after.is_ready,
        "expected task B ready after closing A, got {state_b_after:?}"
    );
    assert!(!state_b_after.is_blocked);
    assert!(state_b_after.unmet_blockers.is_empty());
    assert!(
        store.recently_unblocked().contains_key(&key_b),
        "expected task B to be recorded in recently_unblocked"
    );

    // Reopen task A and verify status returns to open.
    client
        .reopen(&repo.repo_path, &task_a_id)
        .expect("reopen task A");

    let reopened = client
        .show_detail(&repo.repo_path, &task_a_id)
        .expect("show_detail after reopen");
    assert_eq!(reopened.issue.status, "open");
}

#[test]
fn repo_actor_pool_concurrent_serialization_and_discovery() {
    let repo = TempBeadsRepo::new("concurrent", "test");

    // Verify discover_beads_repos finds the freshly initialized temp repo.
    let discovered = discover_beads_repos(std::slice::from_ref(&repo.root), DEFAULT_SCAN_MAX_DEPTH);
    let canonical_repo =
        fs::canonicalize(&repo.repo_path).unwrap_or_else(|_| repo.repo_path.clone());
    assert_eq!(
        discovered.len(),
        1,
        "expected 1 discovered repo under {}, got {discovered:?}",
        repo.root.display()
    );
    assert_eq!(discovered[0].path, canonical_repo);
    assert_eq!(discovered[0].prefix.as_deref(), Some("test"));

    // Build a RepoActorPool backed by the real `bd` binary.
    let mut pool = RepoActorPool::with_config(&repo.bd_bin, None, RetryPolicy::default());
    let actor = pool.ensure_repo("test-concurrent", &repo.repo_path);

    smol::block_on(async {
        let seed_id = actor
            .create(
                CreateBeadInput::new("Seed Bead")
                    .issue_type("task")
                    .priority(2),
            )
            .await
            .expect("seed bead creation");

        // Enqueue 6 concurrent async operations against the same RepoActor.
        let t1 = smol::spawn(actor.create(CreateBeadInput::new("Concurrent Create 1")));
        let t2 = smol::spawn(actor.list_all(false));
        let t3 = smol::spawn(actor.update(
            &seed_id,
            UpdateBeadInput::new().priority(0).add_label("concurrent"),
        ));
        let t4 = smol::spawn(actor.statuses());
        let t5 = smol::spawn(actor.create(CreateBeadInput::new("Concurrent Create 2")));
        let t6 = smol::spawn(actor.list_all(false));

        let id1 = t1
            .await
            .expect("task 1 create must succeed without lock error");
        let list_a = t2
            .await
            .expect("task 2 list_all must succeed without lock error");
        t3.await
            .expect("task 3 update must succeed without lock error");
        let statuses = t4
            .await
            .expect("task 4 statuses must succeed without lock error");
        let id2 = t5
            .await
            .expect("task 5 create must succeed without lock error");
        let list_b = t6
            .await
            .expect("task 6 list_all must succeed without lock error");

        assert!(!id1.is_empty());
        assert!(!id2.is_empty());
        assert_ne!(id1, id2);
        assert!(list_a.iter().any(|b| b.id == seed_id));
        assert!(list_b.iter().any(|b| b.id == seed_id));
        assert!(statuses.iter().any(|s| s.name == "open"));

        // Confirm all writes persisted cleanly.
        let final_list = actor.list_all(false).await.expect("final list_all");
        assert_eq!(final_list.len(), 3, "expected 3 beads in {final_list:?}");

        let updated_seed = final_list
            .iter()
            .find(|b| b.id == seed_id)
            .expect("seed bead in final list");
        assert_eq!(updated_seed.priority, 0);
        assert!(updated_seed.labels.iter().any(|l| l == "concurrent"));
    });
}

#[test]
fn watcher_falls_back_to_polling_when_events_journal_disabled() {
    let repo = TempBeadsRepo::new("poll-default", "test");
    let project_id = "test-poll-default";
    let registry = Arc::new(ProcessRegistry::new());
    let (tx, rx) = unbounded();

    let config = WatcherConfig {
        poll_interval: Duration::from_millis(100),
        periodic_sync_interval: Duration::ZERO,
        reconnect_delay: Duration::from_millis(100),
        initial_since: 0,
        bd_bin: repo.bd_bin.clone(),
        exit_on_stdin_eof: true,
    };

    let mut watcher = EventsWatcher::start_with_registry(
        project_id,
        &repo.repo_path,
        config,
        tx,
        Arc::clone(&registry),
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_polling = false;
    let mut saw_tick = false;
    let mut saw_error = None;

    while !(saw_polling && saw_tick) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for RepoHealth::Polling on default repo (polling={saw_polling}, tick={saw_tick}, error={saw_error:?})"
        );
        match rx.recv_blocking() {
            Ok(WatcherEvent::HealthChanged {
                project_id: pid,
                health: RepoHealth::Polling { reason },
            }) => {
                assert_eq!(pid, project_id);
                assert!(
                    reason
                        .as_deref()
                        .is_some_and(|r| r.to_ascii_lowercase().contains("disabled")),
                    "expected disabled-journal reason, got {reason:?}"
                );
                saw_polling = true;
            }
            Ok(WatcherEvent::HealthChanged {
                health: RepoHealth::Error(msg),
                ..
            }) => {
                saw_error = Some(msg);
            }
            Ok(WatcherEvent::NeedsFullReload {
                project_id: pid,
                reason: ReloadReason::PollingTick,
            }) => {
                assert_eq!(pid, project_id);
                saw_tick = true;
            }
            Ok(_) => {}
            Err(err) => panic!("watcher channel closed unexpectedly: {err}"),
        }
    }

    assert!(
        saw_error.is_none(),
        "disabled-journal fallback must not emit RepoHealth::Error, got {saw_error:?}"
    );
    watcher.stop();
    assert!(registry.is_empty());
}

#[test]
fn watcher_streams_live_events_into_store_preserving_relations_and_counts() {
    let repo = TempBeadsRepo::new("live-journal", "test");
    let client = repo.client();
    let project_id = "test-live-journal";

    client
        .enable_events_journal(&repo.repo_path)
        .expect("enable events journal");

    let mut store = UnifiedStore::new();
    store.upsert_project_snapshot(
        repo.project_config(project_id),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Utc::now(),
    );

    let registry = Arc::new(ProcessRegistry::new());
    let (tx, rx) = unbounded();
    let config = WatcherConfig {
        poll_interval: Duration::from_secs(60),
        periodic_sync_interval: Duration::ZERO,
        reconnect_delay: Duration::from_millis(200),
        initial_since: 0,
        bd_bin: repo.bd_bin.clone(),
        exit_on_stdin_eof: true,
    };

    let mut watcher = EventsWatcher::start_with_registry(
        project_id,
        &repo.repo_path,
        config,
        tx,
        Arc::clone(&registry),
    );

    // Wait for watcher to report Live.
    let live_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            Instant::now() < live_deadline,
            "watcher did not become Live"
        );
        if let Ok(evt) = rx.try_recv() {
            match evt {
                WatcherEvent::HealthChanged {
                    health: RepoHealth::Live,
                    ..
                } => break,
                WatcherEvent::JournalEvent { event, .. } => {
                    store.apply_journal_event(project_id, &event);
                }
                WatcherEvent::HealthChanged {
                    health: RepoHealth::Polling { reason },
                    ..
                } => panic!("expected Live journal stream, got Polling({reason:?})"),
                _ => {}
            }
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    // Perform full live sequence: epic + blocker + child + dep_add + comment + update.
    let epic_id = client
        .create(
            &repo.repo_path,
            &CreateBeadInput::new("Live Epic")
                .issue_type("epic")
                .priority(1),
        )
        .expect("create epic");
    let blocker_id = client
        .create(
            &repo.repo_path,
            &CreateBeadInput::new("Live Blocker")
                .issue_type("task")
                .priority(2),
        )
        .expect("create blocker");
    let child_id = client
        .create(
            &repo.repo_path,
            &CreateBeadInput::new("Live Child")
                .issue_type("task")
                .priority(2)
                .parent(&epic_id),
        )
        .expect("create child");
    client
        .add_dep(&repo.repo_path, &child_id, &blocker_id, Some("blocks"))
        .expect("add blocks dep");
    client
        .add_comment(&repo.repo_path, &child_id, "live journal comment")
        .expect("add comment");
    client
        .update(
            &repo.repo_path,
            &child_id,
            &UpdateBeadInput::new().priority(0),
        )
        .expect("update child priority");

    let epic_key = BeadKey::new(project_id, &epic_id);
    let child_key = BeadKey::new(project_id, &child_id);
    let blocker_key = BeadKey::new(project_id, &blocker_id);

    // Wait until all mutations arrive and are applied cleanly to UnifiedStore.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        while let Ok(evt) = rx.try_recv() {
            if let WatcherEvent::JournalEvent { event, .. } = evt {
                store.apply_journal_event(project_id, &event);
            }
        }
        let child_ready = store.get_bead(&child_key).is_some_and(|b| {
            b.priority == 0
                && b.parent.as_deref() == Some(epic_id.as_str())
                && b.dependencies.len() == 2
                && b.comment_count == 1
        }) && store
            .get_computed(&child_key)
            .is_some_and(|c| c.is_blocked && !c.is_ready)
            && store
                .get_computed(&epic_key)
                .is_some_and(|c| c.epic_progress == Some((0, 1)));
        if child_ready {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for live journal events: child={:?}, child_computed={:?}, epic_computed={:?}",
            store.get_bead(&child_key),
            store.get_computed(&child_key),
            store.get_computed(&epic_key),
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // Close blocker -> child must transition is_blocked -> is_ready while preserving all metadata.
    client
        .close(&repo.repo_path, &blocker_id, Some("Blocker resolved"))
        .expect("close blocker");

    let unblock_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        while let Ok(evt) = rx.try_recv() {
            if let WatcherEvent::JournalEvent { event, .. } = evt {
                store.apply_journal_event(project_id, &event);
            }
        }
        let unblocked = store
            .get_computed(&blocker_key)
            .is_some_and(|c| c.is_closed)
            && store
                .get_computed(&child_key)
                .is_some_and(|c| !c.is_blocked && c.is_ready);
        if unblocked {
            break;
        }
        assert!(
            Instant::now() < unblock_deadline,
            "timed out waiting for unblock: blocker={:?}, child={:?}",
            store.get_computed(&blocker_key),
            store.get_computed(&child_key),
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // Drain any trailing events (bd emits an `update` on child right after blocker close).
    let settle_deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < settle_deadline {
        if let Ok(WatcherEvent::JournalEvent { event, .. }) = rx.try_recv() {
            store.apply_journal_event(project_id, &event);
        } else {
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    let child = store.get_bead(&child_key).expect("child in store");
    assert_eq!(child.parent.as_deref(), Some(epic_id.as_str()));
    assert_eq!(child.dependencies.len(), 2);
    assert_eq!(child.comment_count, 1);
    assert_eq!(child.priority, 0);
    let child_state = store.get_computed(&child_key).expect("child computed");
    assert!(!child_state.is_blocked);
    assert!(child_state.is_ready);
    assert!(store.recently_unblocked().contains_key(&child_key));
    assert_eq!(
        store
            .get_computed(&epic_key)
            .expect("epic computed")
            .epic_progress,
        Some((0, 1))
    );

    // Close child -> epic progress advances to (1, 1).
    client
        .close(&repo.repo_path, &child_id, Some("Child complete"))
        .expect("close child");

    let close_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        while let Ok(evt) = rx.try_recv() {
            if let WatcherEvent::JournalEvent { event, .. } = evt {
                store.apply_journal_event(project_id, &event);
            }
        }
        if store
            .get_computed(&epic_key)
            .is_some_and(|c| c.epic_progress == Some((1, 1)))
        {
            break;
        }
        assert!(
            Instant::now() < close_deadline,
            "timed out waiting for epic progress (1, 1), got {:?}",
            store.get_computed(&epic_key)
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let child_closed = store.get_bead(&child_key).expect("closed child in store");
    assert_eq!(child_closed.parent.as_deref(), Some(epic_id.as_str()));
    assert_eq!(child_closed.dependencies.len(), 2);
    assert_eq!(child_closed.comment_count, 1);

    watcher.stop();
    assert!(registry.is_empty());
}
