//! Bounded scoped worker pool and reusable persistent worker pool shared by
//! the image optimizer, non-image stream compressor, and target-size probe
//! rounds.
//! 有界作用域线程池与可复用持久线程池 — 图片优化、非图流压缩与目标大小探测轮共用。

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::Duration,
};

use super::ensure_not_cancelled;
use crate::error::AppError;

/// Worker channel buffer multiplier relative to worker count.
/// Each queued result may retain stream bytes and caches; keep the backlog
/// bounded while the caller consumes results concurrently.
pub(crate) const CHANNEL_BUFFER_MULTIPLIER: usize = 2;

/// Sizing and cancellation parameters for [`run_worker_pool_with_state`].
pub(crate) struct PoolConfig<'a> {
    pub worker_count: usize,
    pub buffer: usize,
    pub cancel_flag: &'a Arc<AtomicBool>,
    pub task_id: &'a str,
}

/// Distribute `tasks` over `worker_count` scoped threads.
///
/// Workers pull owned tasks and apply `work`; a bounded result channel (`buffer` slots)
/// sends results back in completion order; `on_result` runs on the calling
/// thread, which stays the only thread touching shared state such as the
/// document. The pool owns cancellation: workers exit when the flag flips,
/// and the feed/collect loops abort with `AppError::Cancelled`. The first
/// `on_result` error aborts collection and is returned; worker-side errors
/// travel inside the result payload and are unpacked by the caller.
pub(crate) fn run_worker_pool<T, R, F, G>(
    tasks: Vec<T>,
    worker_count: usize,
    buffer: usize,
    cancel_flag: &Arc<AtomicBool>,
    task_id: &str,
    work: F,
    on_result: G,
) -> Result<(), AppError>
where
    T: Send,
    R: Send,
    F: Fn(T) -> R + Sync,
    G: FnMut(R) -> Result<(), AppError>,
{
    run_worker_pool_with_state(
        tasks,
        PoolConfig {
            worker_count,
            buffer,
            cancel_flag,
            task_id,
        },
        || (),
        |_, task| work(task),
        on_result,
    )
}

/// Like [`run_worker_pool`], but each worker thread initializes its own
/// reusable local state via `init_state` once and passes `&mut S` into every
/// task it processes (e.g. a per-worker `fast_image_resize::Resizer`). The
/// state is dropped automatically when the worker thread exits at the end of
/// the scope, leaving zero global resident memory.
pub(crate) fn run_worker_pool_with_state<S, T, R, I, F, G>(
    tasks: Vec<T>,
    config: PoolConfig<'_>,
    init_state: I,
    work: F,
    mut on_result: G,
) -> Result<(), AppError>
where
    T: Send,
    R: Send,
    I: Fn() -> S + Sync,
    F: Fn(&mut S, T) -> R + Sync,
    G: FnMut(R) -> Result<(), AppError>,
{
    let expected = tasks.len();
    if expected == 0 {
        return Ok(());
    }
    let tasks = Mutex::new(tasks.into_iter());
    let cancel_flag = config.cancel_flag;
    let task_id = config.task_id;
    thread::scope(|scope| -> Result<(), AppError> {
        // Workers pull tasks directly. The caller drains results while they
        // run, so bounded results cannot deadlock behind a blocked producer.
        let (tx, rx) = mpsc::sync_channel(config.buffer.max(1));
        for _ in 0..config.worker_count.max(1) {
            let tx = tx.clone();
            let tasks = &tasks;
            let init_state = &init_state;
            let work = &work;
            scope.spawn(move || {
                let mut state = init_state();
                loop {
                    if cancel_flag.load(Ordering::Relaxed) {
                        return;
                    }
                    let task = tasks.lock().unwrap_or_else(|e| e.into_inner()).next();
                    let Some(task) = task else {
                        return;
                    };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        work(&mut state, task)
                    }))
                    .map_err(|_| {
                        AppError::PdfBuild("A worker task panicked; the run was aborted.".into())
                    });
                    if tx.send(result).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        for _ in 0..expected {
            loop {
                ensure_not_cancelled(cancel_flag, task_id)?;
                match rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(result) => {
                        on_result(result?)?;
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        ensure_not_cancelled(cancel_flag, task_id)?;
                        return Err(AppError::PdfBuild(
                            "A worker exited before returning its result.".into(),
                        ));
                    }
                }
            }
        }
        Ok(())
    })
}

/// Reusable worker pool that keeps a fixed set of threads (and their per-thread
/// state `S`, such as `fast_image_resize::Resizer`) alive across multiple
/// batches. Avoids repeated thread spawn/teardown and glibc malloc arena
/// retention across target-size search rounds.
pub(crate) struct PersistentWorkerPool<T: Send + 'static, R: Send + 'static> {
    job_tx: Option<mpsc::Sender<T>>,
    result_rx: Option<mpsc::Receiver<Result<R, AppError>>>,
    workers: Vec<thread::JoinHandle<()>>,
}

impl<T: Send + 'static, R: Send + 'static> PersistentWorkerPool<T, R> {
    /// Spawn `worker_count` persistent worker threads. Each thread runs
    /// `init_state` once on startup and reuses `&mut S` across every job.
    pub(crate) fn new<S, I, F>(
        worker_count: usize,
        buffer: usize,
        cancel_flag: Arc<AtomicBool>,
        init_state: I,
        work: F,
    ) -> Self
    where
        I: Fn() -> S + Send + Sync + 'static,
        F: Fn(&mut S, T) -> R + Send + Sync + 'static,
    {
        let (job_tx, job_rx) = mpsc::channel::<T>();
        let job_rx = Arc::new(Mutex::new(job_rx));
        let (result_tx, result_rx) = mpsc::sync_channel::<Result<R, AppError>>(buffer.max(1));
        let init_state = Arc::new(init_state);
        let work = Arc::new(work);

        let count = worker_count.max(1);
        let mut workers = Vec::with_capacity(count);
        for _ in 0..count {
            let job_rx = Arc::clone(&job_rx);
            let result_tx = result_tx.clone();
            let cancel_flag = Arc::clone(&cancel_flag);
            let init_state = Arc::clone(&init_state);
            let work = Arc::clone(&work);
            workers.push(thread::spawn(move || {
                let mut state = init_state();
                loop {
                    let task = {
                        let rx = job_rx.lock().unwrap_or_else(|e| e.into_inner());
                        rx.recv()
                    };
                    let Ok(task) = task else {
                        return;
                    };
                    if cancel_flag.load(Ordering::Relaxed) {
                        return;
                    }
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        work(&mut state, task)
                    }))
                    .map_err(|_| {
                        AppError::PdfBuild("A worker task panicked; the run was aborted.".into())
                    });
                    if result_tx.send(result).is_err() {
                        return;
                    }
                }
            }));
        }

        Self {
            job_tx: Some(job_tx),
            result_rx: Some(result_rx),
            workers,
        }
    }

    /// Submit one batch of tasks and collect all results on the calling thread.
    /// On error or cancellation the pool is shut down immediately so no stale
    /// jobs or blocked workers remain.
    pub(crate) fn run_batch<G>(
        &mut self,
        tasks: Vec<T>,
        cancel_flag: &Arc<AtomicBool>,
        task_id: &str,
        mut on_result: G,
    ) -> Result<(), AppError>
    where
        G: FnMut(R) -> Result<(), AppError>,
    {
        let expected = tasks.len();
        if expected == 0 {
            return Ok(());
        }
        let outcome: Result<(), AppError> = (|| {
            let job_tx = self.job_tx.as_ref().ok_or_else(|| {
                AppError::PdfBuild("Persistent worker pool is already shut down.".into())
            })?;
            for task in tasks {
                ensure_not_cancelled(cancel_flag, task_id)?;
                if job_tx.send(task).is_err() {
                    ensure_not_cancelled(cancel_flag, task_id)?;
                    return Err(AppError::PdfBuild(
                        "A worker exited before accepting its task.".into(),
                    ));
                }
            }
            let result_rx = self.result_rx.as_ref().ok_or_else(|| {
                AppError::PdfBuild("Persistent worker pool result channel closed.".into())
            })?;
            for _ in 0..expected {
                loop {
                    ensure_not_cancelled(cancel_flag, task_id)?;
                    match result_rx.recv_timeout(Duration::from_millis(20)) {
                        Ok(result) => {
                            on_result(result?)?;
                            break;
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            ensure_not_cancelled(cancel_flag, task_id)?;
                            return Err(AppError::PdfBuild(
                                "A worker exited before returning its result.".into(),
                            ));
                        }
                    }
                }
            }
            Ok(())
        })();

        if outcome.is_err() {
            self.shutdown();
        }
        outcome
    }

    /// Close both channels (unblocking workers waiting on either recv or send)
    /// and join all worker threads.
    fn shutdown(&mut self) {
        self.job_tx.take();
        self.result_rx.take();
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

impl<T: Send + 'static, R: Send + 'static> Drop for PersistentWorkerPool<T, R> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_results_stop_production_when_consumer_fails() {
        use std::sync::atomic::AtomicUsize;
        let cancel = Arc::new(AtomicBool::new(false));
        let started = AtomicUsize::new(0);
        let result = run_worker_pool(
            (0..1000).collect(),
            2,
            1,
            &cancel,
            "failure",
            |n| {
                started.fetch_add(1, Ordering::SeqCst);
                n
            },
            |_| Err(AppError::Config("stop".into())),
        );
        assert!(result.is_err());
        // One consumed result + one buffered result + one held per worker,
        // plus each worker's final failed send after the receiver closes.
        assert!(started.load(Ordering::SeqCst) <= 6);
    }

    #[test]
    fn consumer_cancellation_releases_blocked_workers() {
        let cancel = Arc::new(AtomicBool::new(false));
        let result = run_worker_pool(
            (0..1000).collect(),
            3,
            1,
            &cancel,
            "cancel",
            |n| n,
            |_| {
                cancel.store(true, Ordering::Relaxed);
                Ok(())
            },
        );
        assert!(matches!(result, Err(AppError::Cancelled(_))));
    }

    #[test]
    fn panicked_task_surfaces_as_an_error_without_killing_the_process() {
        let cancel = Arc::new(AtomicBool::new(false));
        let error = run_worker_pool(
            vec![1u8, 2, 3, 4],
            2,
            4,
            &cancel,
            "test",
            |task| {
                if task == 2 {
                    panic!("boom");
                }
                task
            },
            |_| Ok(()),
        )
        .expect_err("a panicked task must abort the pool with an error");
        assert!(matches!(error, AppError::PdfBuild(message) if message.contains("panicked")));
    }

    #[test]
    fn pool_completes_normally_without_panics() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut seen = 0usize;
        run_worker_pool(
            vec![1u8, 2, 3],
            2,
            4,
            &cancel,
            "test",
            |task| task * 10,
            |result| {
                seen += result as usize;
                Ok(())
            },
        )
        .expect("healthy pool runs");
        assert_eq!(seen, 60);
    }

    #[test]
    fn stateful_pool_initializes_once_per_worker() {
        use std::sync::atomic::AtomicUsize;

        let cancel = Arc::new(AtomicBool::new(false));
        let inits = AtomicUsize::new(0);
        let mut total = 0usize;
        run_worker_pool_with_state(
            (0..32usize).collect(),
            PoolConfig {
                worker_count: 2,
                buffer: 4,
                cancel_flag: &cancel,
                task_id: "stateful",
            },
            || {
                inits.fetch_add(1, Ordering::SeqCst);
                100usize
            },
            |state, task| *state + task,
            |value| {
                total += value;
                Ok(())
            },
        )
        .expect("stateful pool succeeds");
        assert_eq!(inits.load(Ordering::SeqCst), 2);
        assert_eq!(total, 32 * 100 + (0..32usize).sum::<usize>());
    }

    #[test]
    fn persistent_pool_reuses_workers_across_batches_and_handles_cancel() {
        use std::sync::atomic::AtomicUsize;

        let cancel = Arc::new(AtomicBool::new(false));
        let inits = Arc::new(AtomicUsize::new(0));
        let inits_worker = Arc::clone(&inits);
        let mut pool = PersistentWorkerPool::new(
            2,
            2,
            Arc::clone(&cancel),
            move || {
                inits_worker.fetch_add(1, Ordering::SeqCst);
                0usize
            },
            |calls, value: usize| {
                *calls += 1;
                value * 2
            },
        );

        for round in 0..3 {
            let mut sum = 0usize;
            pool.run_batch(
                (1..=10usize).map(|x| x + round).collect(),
                &cancel,
                "persist",
                |v| {
                    sum += v;
                    Ok(())
                },
            )
            .expect("round succeeds");
            assert_eq!(sum, (1..=10usize).map(|x| (x + round) * 2).sum::<usize>());
        }
        assert!(
            inits.load(Ordering::SeqCst) <= 2,
            "workers must not re-initialize across batches"
        );

        let err = pool.run_batch((0..100usize).collect(), &cancel, "persist-cancel", |_| {
            cancel.store(true, Ordering::Relaxed);
            Ok(())
        });
        assert!(matches!(err, Err(AppError::Cancelled(_))));
        drop(pool);
        assert_eq!(
            inits.load(Ordering::SeqCst),
            2,
            "every worker initializes exactly once over the pool's lifetime"
        );
    }
}
