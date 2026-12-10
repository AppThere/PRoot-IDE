//! The shared inference slot (`TOK-020`..`TOK-022`).
//!
//! A lane holds a slot only for one generation (one model turn). Because the
//! slot is released at every turn boundary, a running generation is never cut
//! off, and a lane that starts waiting on a job or the user simply stops
//! asking for the slot. Foreground lanes go before background lanes; within a
//! priority, first come first served. When the slot moves between lanes the
//! [`KvCache`] hook saves the old lane's KV state and restores the new one's
//! (`TOK-021`, llama-server slot save/restore).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use tokio::sync::Notify;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Foreground = 0,
    Background = 1,
}

/// Saves and restores per-lane KV state when the slot changes hands.
#[async_trait]
pub trait KvCache: Send + Sync {
    async fn save(&self, slot: usize, lane: &str);
    async fn restore(&self, slot: usize, lane: &str);
}

struct Waiter {
    priority: Priority,
    seq: u64,
}

struct State {
    /// For each slot: current holder and the lane whose KV state is loaded.
    holders: Vec<Option<String>>,
    loaded: Vec<Option<String>>,
    waiters: VecDeque<Waiter>,
    seq: u64,
    /// (lane, start, end) of finished generations, for utilization (`TOK-032`).
    history: Vec<(String, Instant, Instant)>,
}

#[derive(Clone)]
pub struct InferenceSlots {
    state: Arc<Mutex<State>>,
    notify: Arc<Notify>,
    kv: Option<Arc<dyn KvCache>>,
}

pub struct SlotGuard {
    slots: InferenceSlots,
    pub slot: usize,
    pub lane: String,
    started: Instant,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let mut st = self.slots.state.lock().unwrap();
        st.holders[self.slot] = None;
        st.history
            .push((self.lane.clone(), self.started, Instant::now()));
        if st.history.len() > 10_000 {
            st.history.drain(..5_000);
        }
        drop(st);
        self.slots.notify.notify_waiters();
    }
}

impl InferenceSlots {
    /// `parallel` mirrors llama-server `--parallel N` (`TOK-022`); a distributed cluster defaults to 1.
    pub fn new(parallel: usize, kv: Option<Arc<dyn KvCache>>) -> Self {
        let n = parallel.max(1);
        Self {
            state: Arc::new(Mutex::new(State {
                holders: vec![None; n],
                loaded: vec![None; n],
                waiters: VecDeque::new(),
                seq: 0,
                history: Vec::new(),
            })),
            notify: Arc::new(Notify::new()),
            kv,
        }
    }

    /// Wait for a slot. Hold the guard for exactly one generation.
    pub async fn acquire(&self, lane: &str, priority: Priority) -> SlotGuard {
        let seq = {
            let mut st = self.state.lock().unwrap();
            st.seq += 1;
            let seq = st.seq;
            st.waiters.push_back(Waiter { priority, seq });
            seq
        };
        loop {
            let notified = self.notify.notified();
            let granted = {
                let mut st = self.state.lock().unwrap();
                let best = st
                    .waiters
                    .iter()
                    .min_by_key(|w| (w.priority, w.seq))
                    .map(|w| w.seq);
                let free = st.holders.iter().position(Option::is_none);
                match (best == Some(seq), free) {
                    (true, Some(_)) => {
                        // Prefer a free slot that already holds this lane's KV state.
                        let slot = st
                            .holders
                            .iter()
                            .enumerate()
                            .position(|(i, h)| h.is_none() && st.loaded[i].as_deref() == Some(lane))
                            .or(free)
                            .unwrap();
                        st.waiters.retain(|w| w.seq != seq);
                        st.holders[slot] = Some(lane.into());
                        let previous = st.loaded[slot].replace(lane.into());
                        Some((slot, previous))
                    }
                    _ => None,
                }
            };
            if let Some((slot, previous)) = granted {
                // Another waiter may be able to take a different free slot.
                self.notify.notify_waiters();
                if let Some(kv) = &self.kv {
                    if previous.as_deref() != Some(lane) {
                        if let Some(prev) = &previous {
                            kv.save(slot, prev).await;
                        }
                        kv.restore(slot, lane).await;
                    }
                }
                return SlotGuard {
                    slots: self.clone(),
                    slot,
                    lane: lane.into(),
                    started: Instant::now(),
                };
            }
            notified.await;
        }
    }

    /// Share of wall-clock time in the window that a slot spent generating (`TOK-032`).
    pub fn utilization(&self, window: std::time::Duration) -> f64 {
        let st = self.state.lock().unwrap();
        let now = Instant::now();
        let from = now.checked_sub(window).unwrap_or(now);
        let busy: f64 = st
            .history
            .iter()
            .map(|(_, s, e)| {
                (*e).max(from)
                    .saturating_duration_since((*s).max(from))
                    .as_secs_f64()
            })
            .sum();
        let slots = st.holders.len() as f64;
        (busy / (window.as_secs_f64() * slots)).min(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[derive(Default)]
    struct RecordingKv(Mutex<Vec<String>>);

    #[async_trait]
    impl KvCache for RecordingKv {
        async fn save(&self, slot: usize, lane: &str) {
            self.0.lock().unwrap().push(format!("save {slot} {lane}"));
        }
        async fn restore(&self, slot: usize, lane: &str) {
            self.0
                .lock()
                .unwrap()
                .push(format!("restore {slot} {lane}"));
        }
    }

    #[tokio::test]
    async fn tok_020_switches_only_at_turn_boundaries_and_tok_021_saves_kv() {
        let kv = Arc::new(RecordingKv::default());
        let slots = InferenceSlots::new(1, Some(kv.clone()));
        let g = slots.acquire("a", Priority::Background).await;
        let s2 = slots.clone();
        let waiter = tokio::spawn(async move {
            let g = s2.acquire("b", Priority::Background).await;
            g.lane.clone()
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!waiter.is_finished(), "b must wait while a is generating");
        drop(g); // turn boundary
        assert_eq!(waiter.await.unwrap(), "b");
        let log = kv.0.lock().unwrap().clone();
        assert_eq!(log, vec!["restore 0 a", "save 0 a", "restore 0 b"]);
    }

    #[tokio::test]
    async fn foreground_lanes_go_first() {
        let slots = InferenceSlots::new(1, None);
        let g = slots.acquire("x", Priority::Background).await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut handles = Vec::new();
        for (lane, p) in [("bg", Priority::Background), ("fg", Priority::Foreground)] {
            let s = slots.clone();
            let o = order.clone();
            handles.push(tokio::spawn(async move {
                let _g = s.acquire(lane, p).await;
                o.lock().unwrap().push(lane);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(g);
        for h in handles {
            h.await.unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec!["fg", "bg"]);
    }

    #[tokio::test]
    async fn tok_022_parallel_slots_run_concurrently() {
        let slots = InferenceSlots::new(2, None);
        let a = slots.acquire("a", Priority::Background).await;
        let b = tokio::time::timeout(
            Duration::from_millis(100),
            slots.acquire("b", Priority::Background),
        )
        .await;
        assert!(b.is_ok());
        assert_ne!(a.slot, b.unwrap().slot);
    }

    #[tokio::test]
    async fn tok_032_utilization() {
        let slots = InferenceSlots::new(1, None);
        {
            let _g = slots.acquire("a", Priority::Foreground).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let u = slots.utilization(Duration::from_millis(100));
        assert!(u > 0.3 && u <= 1.0, "{u}");
    }
}
