use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use super::job::JobId;

#[derive(Debug, Clone)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Default)]
pub struct Scheduler {
    analysis_queue: VecDeque<JobId>,
    analysis_active: Vec<JobId>,
    compression_active: bool,
    cancellation_in_flight: bool,
    active_tokens: Vec<(JobId, CancelToken)>,
}

impl Scheduler {
    pub fn queue_analysis(&mut self, id: JobId) -> bool {
        if self.analysis_active.contains(&id) || self.analysis_queue.contains(&id) {
            return false;
        }
        self.analysis_queue.push_back(id);
        true
    }

    pub fn pop_analysis(&mut self) -> Option<JobId> {
        self.pop_analysis_with_limit(2)
    }

    pub fn pop_analysis_with_limit(&mut self, limit: usize) -> Option<JobId> {
        if limit == 0 || self.analysis_active.len() >= limit || self.cancellation_in_flight {
            return None;
        }
        let next = self.analysis_queue.pop_front()?;
        self.analysis_active.push(next);
        Some(next)
    }

    pub fn finish_analysis(&mut self, id: JobId) {
        self.analysis_active.retain(|active| *active != id);
    }

    pub fn clear_queued_analysis(&mut self) {
        self.analysis_queue.clear();
    }

    pub fn has_pending_analysis(&self) -> bool {
        !self.analysis_active.is_empty() || !self.analysis_queue.is_empty()
    }

    pub fn queued_analysis_len(&self) -> usize {
        self.analysis_queue.len()
    }

    pub fn active_analysis_len(&self) -> usize {
        self.analysis_active.len()
    }

    pub fn begin_compression(&mut self) -> bool {
        if self.compression_active || self.cancellation_in_flight {
            return false;
        }
        self.compression_active = true;
        true
    }

    pub fn finish_compression(&mut self) {
        self.compression_active = false;
    }

    pub fn register_token(&mut self, id: JobId, token: CancelToken) {
        self.active_tokens.push((id, token));
    }

    pub fn unregister_token(&mut self, id: JobId, token: &CancelToken) {
        self.active_tokens
            .retain(|(job_id, active)| *job_id != id || !Arc::ptr_eq(&active.0, &token.0));
    }

    /// Cancel a single job's queued or active work (e.g. when removed from the queue).
    pub fn cancel_job(&mut self, id: JobId) -> bool {
        self.analysis_queue.retain(|queued| *queued != id);
        let mut cancelled = false;
        for (job_id, token) in &self.active_tokens {
            if *job_id == id {
                token.cancel();
                cancelled = true;
            }
        }
        cancelled
    }

    /// Mark cancellation now, cancel every currently active core call, and
    /// hold the scheduler lock until the caller observes all worker joins.
    pub fn begin_cancel(&mut self) -> Vec<(JobId, CancelToken)> {
        self.cancellation_in_flight = true;
        self.clear_queued_analysis();
        for (_, token) in &self.active_tokens {
            token.cancel();
        }
        self.active_tokens.clone()
    }

    pub fn finish_cancel(&mut self) {
        self.cancellation_in_flight = false;
        self.analysis_active.clear();
        self.compression_active = false;
        self.active_tokens.clear();
    }

    pub fn is_locked(&self) -> bool {
        self.compression_active || self.cancellation_in_flight
    }

    pub fn analysis_running(&self) -> bool {
        !self.analysis_active.is_empty()
    }

    pub fn compression_running(&self) -> bool {
        self.compression_active
    }

    pub fn cancellation_in_flight(&self) -> bool {
        self.cancellation_in_flight
    }
}

pub fn analysis_concurrency(job_count: usize, logical_cpus: usize) -> usize {
    compression_concurrency(job_count, logical_cpus)
}

pub fn compression_concurrency(job_count: usize, logical_cpus: usize) -> usize {
    if job_count <= 1 {
        return job_count;
    }
    let cpu = if logical_cpus == 0 { 4 } else { logical_cpus };
    2_usize.min((cpu / 2).max(1)).min(job_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analysis_is_fifo_with_bounded_concurrency_and_suppresses_duplicates() {
        let mut scheduler = Scheduler::default();
        assert!(scheduler.queue_analysis(JobId(1)));
        assert!(!scheduler.queue_analysis(JobId(1)));
        assert!(scheduler.queue_analysis(JobId(2)));
        assert!(scheduler.queue_analysis(JobId(3)));
        assert_eq!(scheduler.pop_analysis(), Some(JobId(1)));
        assert!(!scheduler.queue_analysis(JobId(1)));
        assert_eq!(scheduler.pop_analysis(), Some(JobId(2)));
        assert_eq!(scheduler.pop_analysis(), None);
        assert_eq!(scheduler.active_analysis_len(), 2);
        assert!(scheduler.analysis_running());
        scheduler.finish_analysis(JobId(1));
        assert_eq!(scheduler.active_analysis_len(), 1);
        assert_eq!(scheduler.pop_analysis(), Some(JobId(3)));
        assert_eq!(scheduler.pop_analysis(), None);
        scheduler.finish_analysis(JobId(2));
        scheduler.finish_analysis(JobId(3));
        assert!(!scheduler.analysis_running());
        assert!(!scheduler.has_pending_analysis());
    }

    #[test]
    fn analysis_limit_one_stays_strictly_serial() {
        let mut scheduler = Scheduler::default();
        assert!(scheduler.queue_analysis(JobId(1)));
        assert!(scheduler.queue_analysis(JobId(2)));
        assert_eq!(scheduler.pop_analysis_with_limit(1), Some(JobId(1)));
        assert_eq!(scheduler.pop_analysis_with_limit(1), None);
        scheduler.finish_analysis(JobId(1));
        assert_eq!(scheduler.pop_analysis_with_limit(1), Some(JobId(2)));
    }

    #[test]
    fn cancellation_cancels_all_active_analyses_and_keeps_lock_until_settled() {
        let mut scheduler = Scheduler::default();
        scheduler.queue_analysis(JobId(1));
        scheduler.queue_analysis(JobId(2));
        scheduler.queue_analysis(JobId(3));
        assert_eq!(scheduler.pop_analysis(), Some(JobId(1)));
        assert_eq!(scheduler.pop_analysis(), Some(JobId(2)));
        let first_token = CancelToken::new();
        let second_token = CancelToken::new();
        scheduler.register_token(JobId(1), first_token.clone());
        scheduler.register_token(JobId(2), second_token.clone());

        let active = scheduler.begin_cancel();
        assert_eq!(active.len(), 2);
        assert!(first_token.is_cancelled());
        assert!(second_token.is_cancelled());
        assert!(scheduler.is_locked());
        assert_eq!(scheduler.queued_analysis_len(), 0);
        assert_eq!(scheduler.pop_analysis(), None);

        scheduler.finish_cancel();
        assert!(!scheduler.is_locked());
        assert!(!scheduler.analysis_running());
        assert!(!scheduler.has_pending_analysis());
    }

    #[test]
    fn cancellation_sets_flags_and_keeps_lock_until_workers_settle() {
        let mut scheduler = Scheduler::default();
        assert!(scheduler.begin_compression());
        let token = CancelToken::new();
        scheduler.register_token(JobId(1), token);
        let active = scheduler.begin_cancel();
        assert!(active[0].1.is_cancelled());
        assert!(scheduler.is_locked());
        scheduler.finish_cancel();
        assert!(!scheduler.is_locked());
    }

    #[test]
    fn analysis_and_compression_parallelism_match_frontend_cap() {
        for concurrency in [analysis_concurrency, compression_concurrency] {
            assert_eq!(concurrency(0, 16), 0);
            assert_eq!(concurrency(1, 16), 1);
            assert_eq!(concurrency(8, 1), 1);
            assert_eq!(concurrency(8, 4), 2);
            assert_eq!(concurrency(8, 16), 2);
            assert_eq!(concurrency(8, 0), 2);
        }
    }

    #[test]
    fn cancel_job_drops_queued_entry_and_signals_active_token() {
        let mut scheduler = Scheduler::default();
        scheduler.queue_analysis(JobId(1));
        scheduler.queue_analysis(JobId(2));
        assert_eq!(scheduler.pop_analysis(), Some(JobId(1)));
        let active_token = CancelToken::new();
        scheduler.register_token(JobId(1), active_token.clone());

        assert!(!scheduler.cancel_job(JobId(2)));
        assert!(scheduler.cancel_job(JobId(1)));
        assert!(active_token.is_cancelled());

        scheduler.finish_analysis(JobId(1));
        assert_eq!(scheduler.pop_analysis(), None);
    }
}
