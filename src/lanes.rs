//! Ordered lanes for notification work.
//!
//! Work submitted under one key runs one job at a time, in the order it was submitted; work under
//! different keys runs concurrently. The notifier submits each change in commit order (an effect
//! published by the store runs under its writer lock, so two commits' effects never interleave),
//! so the notifications about one entity, or about one tenant's Context Source registrations,
//! leave in the order the changes were committed.
//!
//! A lane exists while it has work: the first job starts a task that drains the lane and removes
//! it when it is empty. Each job runs as a task of its own, so a job that panics ends that job and
//! the lane goes on with the next one.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::hash::Hash;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

type Job = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

pub struct Lanes<K> {
    queued: Arc<Mutex<HashMap<K, VecDeque<Job>>>>,
}

impl<K> Clone for Lanes<K> {
    fn clone(&self) -> Self {
        Self { queued: self.queued.clone() }
    }
}

impl<K> Default for Lanes<K> {
    fn default() -> Self {
        Self { queued: Arc::default() }
    }
}

impl<K: Eq + Hash + Clone + Send + 'static> Lanes<K> {
    /// Runs `job` after every job submitted before it under `key`. Must be called inside a Tokio
    /// runtime.
    pub fn submit(&self, key: K, job: impl Future<Output = ()> + Send + 'static) {
        let job: Job = Box::pin(job);
        {
            let mut queued = self.queued.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(lane) = queued.get_mut(&key) {
                // The lane's task is running; it takes this job when the earlier ones are done.
                lane.push_back(job);
                return;
            }
            queued.insert(key.clone(), VecDeque::new());
        }
        let lanes = self.clone();
        tokio::spawn(async move {
            let mut next = Some(job);
            while let Some(job) = next {
                // A panic ends this job's task only; the lane continues.
                let _ = tokio::spawn(job).await;
                next = lanes.take(&key);
            }
        });
    }

    /// The lane's next job, or None after removing the empty lane (in one step under the lock, so
    /// a job submitted meanwhile either is taken here or starts a new lane).
    fn take(&self, key: &K) -> Option<Job> {
        let mut queued = self.queued.lock().unwrap_or_else(|e| e.into_inner());
        let lane = queued.get_mut(key)?;
        match lane.pop_front() {
            Some(job) => Some(job),
            None => {
                queued.remove(key);
                None
            }
        }
    }

    /// Lanes that have work queued or running.
    #[cfg(test)]
    pub fn active(&self) -> usize {
        self.queued.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::{mpsc, oneshot};

    /// A job that reports when it starts, waits for its gate, then reports that it ended.
    async fn gated(name: &'static str, log: mpsc::UnboundedSender<String>, gate: oneshot::Receiver<()>) {
        let _ = log.send(format!("start {name}"));
        let _ = gate.await;
        let _ = log.send(format!("end {name}"));
    }

    async fn expect(rx: &mut mpsc::UnboundedReceiver<String>, what: &str) {
        let got = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect(what).unwrap();
        assert_eq!(got, what);
    }

    async fn quiet(rx: &mut mpsc::UnboundedReceiver<String>) {
        let got = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await;
        assert!(got.is_err(), "unexpected: {got:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn jobs_under_one_key_run_one_at_a_time_in_submission_order() {
        let lanes = Lanes::default();
        let (log, mut rx) = mpsc::unbounded_channel();
        let (open1, gate1) = oneshot::channel();
        let (open2, gate2) = oneshot::channel();
        let (open3, gate3) = oneshot::channel();
        lanes.submit("e1", gated("first", log.clone(), gate1));
        lanes.submit("e1", gated("second", log.clone(), gate2));
        lanes.submit("e1", gated("third", log.clone(), gate3));
        expect(&mut rx, "start first").await;
        // The second has not started while the first is held.
        quiet(&mut rx).await;
        open2.send(()).unwrap();
        open3.send(()).unwrap();
        quiet(&mut rx).await;
        open1.send(()).unwrap();
        for step in ["end first", "start second", "end second", "start third", "end third"] {
            expect(&mut rx, step).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(lanes.active(), 0, "an empty lane is removed");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn different_keys_do_not_wait_for_each_other() {
        let lanes = Lanes::default();
        let (log, mut rx) = mpsc::unbounded_channel();
        let (open_slow, slow) = oneshot::channel();
        let (open_fast, fast) = oneshot::channel();
        lanes.submit("slow", gated("slow", log.clone(), slow));
        expect(&mut rx, "start slow").await;
        lanes.submit("fast", gated("fast", log.clone(), fast));
        expect(&mut rx, "start fast").await;
        open_fast.send(()).unwrap();
        expect(&mut rx, "end fast").await;
        open_slow.send(()).unwrap();
        expect(&mut rx, "end slow").await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_that_panics_does_not_stop_its_lane() {
        let lanes = Lanes::default();
        let (log, mut rx) = mpsc::unbounded_channel::<String>();
        lanes.submit("k", async { panic!("job failed on purpose") });
        let after = log.clone();
        lanes.submit("k", async move {
            let _ = after.send("after".into());
        });
        expect(&mut rx, "after").await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_lane_emptied_and_used_again_keeps_order() {
        let lanes = Lanes::default();
        let (log, mut rx) = mpsc::unbounded_channel::<String>();
        for round in 0..50 {
            for n in 0..4 {
                let log = log.clone();
                lanes.submit("k", async move {
                    tokio::task::yield_now().await;
                    let _ = log.send(format!("{round}.{n}"));
                });
            }
            if round % 7 == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        for round in 0..50 {
            for n in 0..4 {
                expect(&mut rx, &format!("{round}.{n}")).await;
            }
        }
    }
}
