//! Background job queue with bounded concurrency (default 2), cooperative
//! cancellation, throttled fractional progress, and snapshot notifications.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use chrono::{DateTime, Utc};
use aetherdrop_core::{
    CancellationToken, FileOutcome, FileSet, OperationContext, OperationDescriptor,
    OperationRegistry, OutcomeStatus,
};
use parking_lot::RwLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Running,
    Completed,
    Canceled,
}

#[derive(Debug, Clone)]
pub struct JobSnapshot {
    pub id: u64,
    pub created_utc: DateTime<Utc>,
    pub operation: OperationDescriptor,
    pub files: FileSet,
    pub state: JobState,
    pub outcomes: Vec<FileOutcome>,
    pub total: usize,
    pub processed: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub skipped: usize,
    pub current_file: Option<PathBuf>,
    pub current_fraction: f32,
}

impl JobSnapshot {
    pub fn is_finished(&self) -> bool {
        matches!(self.state, JobState::Completed | JobState::Canceled)
    }

    pub fn overall_progress(&self) -> f32 {
        if self.total == 0 {
            return if self.is_finished() { 1.0 } else { 0.0 };
        }
        let base = self.processed as f32;
        let frac = if self.is_finished() {
            0.0
        } else {
            self.current_fraction.clamp(0.0, 1.0)
        };
        ((base + frac) / self.total as f32).clamp(0.0, 1.0)
    }
}

pub type JobListener = Arc<dyn Fn(&JobSnapshot) + Send + Sync>;

struct JobInner {
    snapshot: RwLock<JobSnapshot>,
    token: CancellationToken,
    listeners: RwLock<Vec<JobListener>>,
    done_pair: (Mutex<bool>, Condvar),
}

/// Handle to an enqueued or running background job.
#[derive(Clone)]
pub struct JobHandle {
    inner: Arc<JobInner>,
}

impl JobHandle {
    pub fn id(&self) -> u64 {
        self.inner.snapshot.read().id
    }

    pub fn snapshot(&self) -> JobSnapshot {
        self.inner.snapshot.read().clone()
    }

    pub fn cancel(&self) {
        self.inner.token.cancel();
    }

    pub fn is_finished(&self) -> bool {
        self.inner.snapshot.read().is_finished()
    }

    pub fn on_change(&self, listener: JobListener) {
        self.inner.listeners.write().push(listener);
    }

    pub fn wait(&self) -> JobSnapshot {
        let (lock, cvar) = &self.inner.done_pair;
        let mut done = lock.lock().unwrap();
        while !*done {
            done = cvar.wait(done).unwrap();
        }
        self.snapshot()
    }

    fn notify(&self) {
        let snap = self.snapshot();
        let listeners = self.inner.listeners.read().clone();
        for cb in listeners {
            cb(&snap);
        }
    }

    fn mark_done(&self) {
        let (lock, cvar) = &self.inner.done_pair;
        let mut done = lock.lock().unwrap();
        *done = true;
        cvar.notify_all();
    }
}

/// Simple counting semaphore for bounding concurrent background jobs.
struct Semaphore {
    state: Mutex<usize>,
    cvar: Condvar,
}

impl Semaphore {
    fn new(permits: usize) -> Self {
        Self {
            state: Mutex::new(permits.max(1)),
            cvar: Condvar::new(),
        }
    }

    fn acquire(&self) {
        let mut count = self.state.lock().unwrap();
        while *count == 0 {
            count = self.cvar.wait(count).unwrap();
        }
        *count -= 1;
    }

    fn release(&self) {
        let mut count = self.state.lock().unwrap();
        *count += 1;
        self.cvar.notify_one();
    }
}

/// Executes operations asynchronously with bounded concurrency (default: 2).
pub struct JobQueue {
    registry: Arc<OperationRegistry>,
    semaphore: Arc<Semaphore>,
    next_id: AtomicU64,
    active: Arc<RwLock<Vec<JobHandle>>>,
    on_started: Arc<RwLock<Vec<JobListener>>>,
}

impl JobQueue {
    pub fn new(registry: Arc<OperationRegistry>, max_concurrent_jobs: usize) -> Self {
        Self {
            registry,
            semaphore: Arc::new(Semaphore::new(max_concurrent_jobs)),
            next_id: AtomicU64::new(1),
            active: Arc::new(RwLock::new(Vec::new())),
            on_started: Arc::new(RwLock::new(Vec::new())),
        }
    }

    pub fn on_job_started(&self, listener: JobListener) {
        self.on_started.write().push(listener);
    }

    pub fn active_jobs(&self) -> Vec<JobHandle> {
        self.active.read().clone()
    }

    pub fn enqueue(
        &self,
        op: OperationDescriptor,
        files: FileSet,
        ctx: OperationContext,
    ) -> JobHandle {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let total = files.len();
        let initial = JobSnapshot {
            id,
            created_utc: Utc::now(),
            operation: op.clone(),
            files: files.clone(),
            state: JobState::Queued,
            outcomes: Vec::with_capacity(total),
            total,
            processed: 0,
            succeeded: 0,
            failed: 0,
            skipped: 0,
            current_file: files.first().cloned(),
            current_fraction: 0.0,
        };

        let handle = JobHandle {
            inner: Arc::new(JobInner {
                snapshot: RwLock::new(initial),
                token: CancellationToken::new(),
                listeners: RwLock::new(Vec::new()),
                done_pair: (Mutex::new(false), Condvar::new()),
            }),
        };

        self.active.write().push(handle.clone());
        {
            let snap = handle.snapshot();
            let cbs = self.on_started.read().clone();
            for cb in cbs {
                cb(&snap);
            }
        }

        let registry = Arc::clone(&self.registry);
        let semaphore = Arc::clone(&self.semaphore);
        let active = Arc::clone(&self.active);
        let job = handle.clone();

        thread::Builder::new()
            .name(format!("aetherdrop-job-{id}"))
            .spawn(move || {
                semaphore.acquire();
                let _release = ReleaseGuard(&semaphore);

                if job.inner.token.is_canceled() {
                    let mut snap = job.inner.snapshot.write();
                    snap.state = JobState::Canceled;
                    for f in files.iter() {
                        snap.outcomes.push(FileOutcome::canceled(f));
                    }
                    snap.processed = snap.total;
                    drop(snap);
                    job.notify();
                    job.mark_done();
                    active.write().retain(|j| j.id() != id);
                    return;
                }

                {
                    let mut snap = job.inner.snapshot.write();
                    snap.state = JobState::Running;
                }
                job.notify();

                let mut run_ctx = ctx;
                let frac_job = job.clone();
                run_ctx.report_file_fraction = Some(Arc::new(move |f: f32| {
                    let clamped = f.clamp(0.0, 1.0);
                    let changed = {
                        let mut snap = frac_job.inner.snapshot.write();
                        if (snap.current_fraction - clamped).abs() >= 0.01 {
                            snap.current_fraction = clamped;
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        frac_job.notify();
                    }
                }));

                let reported_sources = Mutex::new(HashSet::<String>::new());
                let report_job = job.clone();
                let report = |outcome: FileOutcome| {
                    let key = outcome.source.to_string_lossy().to_lowercase();
                    reported_sources.lock().unwrap().insert(key);
                    {
                        let mut snap = report_job.inner.snapshot.write();
                        match outcome.status {
                            OutcomeStatus::Succeeded => snap.succeeded += 1,
                            OutcomeStatus::Failed => snap.failed += 1,
                            OutcomeStatus::Skipped => snap.skipped += 1,
                            OutcomeStatus::Canceled => {}
                        }
                        snap.outcomes.push(outcome);
                        snap.processed = snap.outcomes.len();
                        snap.current_fraction = 0.0;
                    }
                    report_job.notify();
                };

                if let Some(provider) = registry.provider_for(&op) {
                    provider.execute(&op, &files, &run_ctx, &report, &job.inner.token);
                } else {
                    for f in files.iter() {
                        report(FileOutcome::failed(f, "Operation provider not found."));
                    }
                }

                // Mark any unreported files as Failed or Canceled
                let reported = reported_sources.lock().unwrap();
                let canceled = job.inner.token.is_canceled();
                {
                    let mut snap = job.inner.snapshot.write();
                    for f in files.iter() {
                        let key = f.to_string_lossy().to_lowercase();
                        if !reported.contains(&key) {
                            if canceled {
                                snap.outcomes.push(FileOutcome::canceled(f));
                            } else {
                                snap.failed += 1;
                                snap.outcomes.push(FileOutcome::failed(
                                    f,
                                    "The operation finished without reporting this file.",
                                ));
                            }
                        }
                    }
                    snap.processed = snap.outcomes.len();
                    snap.current_fraction = 1.0;
                    snap.state = if canceled {
                        JobState::Canceled
                    } else {
                        JobState::Completed
                    };
                }
                job.notify();
                job.mark_done();
                active.write().retain(|j| j.id() != id);
            })
            .expect("failed to spawn job thread");

        handle
    }
}

struct ReleaseGuard<'a>(&'a Semaphore);
impl Drop for ReleaseGuard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}
