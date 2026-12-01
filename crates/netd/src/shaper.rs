//! Per-(app, direction) rate limiting: token buckets with bounded FIFO queues.
//!
//! Semantics: a packet may leave while the bucket holds a positive balance;
//! its size is then debited (the balance may go negative). This keeps the
//! long-run rate exact even for packets larger than the burst (LSO segments).
//! Packets wait in a FIFO while the balance is ≤ 0; the queue is bounded to
//! ≈ rate × 250 ms (min 64 KB) and tail-drops beyond that so TCP backs off.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

pub const NS_PER_SEC: f64 = 1_000_000_000.0;
/// Queue depth bound, expressed as time at the configured rate.
pub const QUEUE_TIME_SECS: f64 = 0.25;
pub const MIN_QUEUE_BYTES: usize = 64 * 1024;
/// Burst allowance (bucket capacity) as time at the configured rate.
pub const BURST_SECS: f64 = 0.1;
pub const MIN_BURST_BYTES: f64 = 2.0 * 1514.0;

#[derive(Debug, Clone)]
pub struct TokenBucket {
    rate: f64,
    capacity: f64,
    tokens: f64,
    last_ns: u64,
}

impl TokenBucket {
    /// A full bucket for `rate` bytes/s.
    pub fn new(rate: u64, now_ns: u64) -> Self {
        let capacity = burst_for(rate);
        Self { rate: rate.max(1) as f64, capacity, tokens: capacity, last_ns: now_ns }
    }

    pub fn rate(&self) -> u64 {
        self.rate as u64
    }

    #[cfg(test)]
    pub fn tokens(&self) -> f64 {
        self.tokens
    }

    pub fn set_rate(&mut self, rate: u64, now_ns: u64) {
        self.refill(now_ns);
        self.rate = rate.max(1) as f64;
        self.capacity = burst_for(rate);
        if self.tokens > self.capacity {
            self.tokens = self.capacity;
        }
    }

    pub fn refill(&mut self, now_ns: u64) {
        if now_ns > self.last_ns {
            let dt = (now_ns - self.last_ns) as f64 / NS_PER_SEC;
            self.tokens = (self.tokens + dt * self.rate).min(self.capacity);
            self.last_ns = now_ns;
        }
    }

    pub fn ready(&self) -> bool {
        self.tokens > 0.0
    }

    pub fn consume(&mut self, bytes: usize) {
        self.tokens -= bytes as f64;
    }

    /// Nanoseconds until the balance turns positive again.
    #[cfg(test)]
    pub fn ns_until_ready(&self) -> u64 {
        if self.tokens > 0.0 {
            0
        } else {
            ((-self.tokens + 1.0) * NS_PER_SEC / self.rate).ceil() as u64
        }
    }
}

pub fn burst_for(rate: u64) -> f64 {
    (rate as f64 * BURST_SECS).max(MIN_BURST_BYTES)
}

pub fn queue_limit_for(rate: u64) -> usize {
    ((rate as f64 * QUEUE_TIME_SECS) as usize).max(MIN_QUEUE_BYTES)
}

pub enum Admit<T> {
    /// Send now (tokens debited).
    Send(T),
    /// Held in the queue; [`ShapedQueue::release`] will hand it out.
    Queued,
    /// Queue full — tail drop.
    Dropped(T),
}

#[derive(Debug)]
pub struct ShapedQueue<T> {
    bucket: TokenBucket,
    q: VecDeque<(usize, T)>,
    queued_bytes: usize,
    limit_bytes: usize,
    pub dropped_pkts: u64,
    pub dropped_bytes: u64,
}

impl<T> ShapedQueue<T> {
    pub fn new(rate: u64, now_ns: u64) -> Self {
        Self {
            bucket: TokenBucket::new(rate, now_ns),
            q: VecDeque::new(),
            queued_bytes: 0,
            limit_bytes: queue_limit_for(rate),
            dropped_pkts: 0,
            dropped_bytes: 0,
        }
    }

    pub fn rate(&self) -> u64 {
        self.bucket.rate()
    }

    pub fn set_rate(&mut self, rate: u64, now_ns: u64) {
        self.bucket.set_rate(rate, now_ns);
        self.limit_bytes = queue_limit_for(rate);
    }

    pub fn len(&self) -> usize {
        self.q.len()
    }

    #[cfg(test)]
    pub fn queued_bytes(&self) -> usize {
        self.queued_bytes
    }

    pub fn admit(&mut self, len: usize, item: T, now_ns: u64) -> Admit<T> {
        self.bucket.refill(now_ns);
        if self.q.is_empty() && self.bucket.ready() {
            self.bucket.consume(len);
            return Admit::Send(item);
        }
        if self.queued_bytes + len > self.limit_bytes {
            self.dropped_pkts += 1;
            self.dropped_bytes += len as u64;
            return Admit::Dropped(item);
        }
        self.queued_bytes += len;
        self.q.push_back((len, item));
        Admit::Queued
    }

    /// Move every packet the bucket allows into `out` (FIFO order).
    pub fn release(&mut self, now_ns: u64, out: &mut Vec<T>) -> usize {
        self.bucket.refill(now_ns);
        let mut n = 0;
        while self.bucket.ready() {
            let Some((len, item)) = self.q.pop_front() else { break };
            self.queued_bytes -= len;
            self.bucket.consume(len);
            out.push(item);
            n += 1;
        }
        n
    }

    /// Hand out everything regardless of tokens (limit removed / shutdown).
    pub fn drain(&mut self, out: &mut Vec<T>) {
        out.extend(self.q.drain(..).map(|(_, t)| t));
        self.queued_bytes = 0;
    }

    #[cfg(test)]
    pub fn ns_until_ready(&self) -> Option<u64> {
        (!self.q.is_empty()).then(|| self.bucket.ns_until_ready())
    }
}

/// A set of shaped queues keyed by e.g. `(app, direction)`.
#[derive(Debug)]
pub struct Shaper<K, T> {
    queues: HashMap<K, ShapedQueue<T>>,
}

impl<K: Eq + Hash + Clone, T> Default for Shaper<K, T> {
    fn default() -> Self {
        Self { queues: HashMap::new() }
    }
}

impl<K: Eq + Hash + Clone, T> Shaper<K, T> {
    /// Install the current limits. Queues whose key vanished are drained into
    /// `flush` (sent immediately), changed rates are applied in place.
    pub fn set_limits(&mut self, limits: &HashMap<K, u64>, now_ns: u64, flush: &mut Vec<T>) {
        self.queues.retain(|k, q| {
            if limits.contains_key(k) {
                true
            } else {
                q.drain(flush);
                false
            }
        });
        for (k, &rate) in limits {
            match self.queues.get_mut(k) {
                Some(q) => {
                    if q.rate() != rate.max(1) {
                        q.set_rate(rate, now_ns)
                    }
                }
                None => {
                    self.queues.insert(k.clone(), ShapedQueue::new(rate, now_ns));
                }
            }
        }
    }

    #[cfg(test)]
    pub fn has(&self, k: &K) -> bool {
        self.queues.contains_key(k)
    }

    pub fn admit(&mut self, k: &K, len: usize, item: T, now_ns: u64) -> Admit<T> {
        match self.queues.get_mut(k) {
            Some(q) => q.admit(len, item, now_ns),
            None => Admit::Send(item),
        }
    }

    pub fn release_all(&mut self, now_ns: u64, out: &mut Vec<T>) -> usize {
        self.queues.values_mut().map(|q| q.release(now_ns, out)).sum()
    }

    pub fn drain_all(&mut self, out: &mut Vec<T>) {
        for q in self.queues.values_mut() {
            q.drain(out);
        }
    }

    pub fn queued_packets(&self) -> usize {
        self.queues.values().map(|q| q.len()).sum()
    }

    /// Time until the earliest queue can release something.
    #[cfg(test)]
    pub fn next_ready_ns(&self) -> Option<u64> {
        self.queues.values().filter_map(|q| q.ns_until_ready()).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn bucket_refill_and_capacity() {
        let mut b = TokenBucket::new(100_000, 0); // 100 KB/s, burst 10 KB
        assert_eq!(b.tokens(), 10_000.0);
        b.consume(15_000);
        assert_eq!(b.tokens(), -5_000.0);
        assert!(!b.ready());
        // 50 ms later: +5000 → 0, still not ready (needs > 0)
        b.refill(50 * MS);
        assert!(b.tokens().abs() < 1e-6);
        assert!(!b.ready());
        b.refill(51 * MS);
        assert!(b.ready());
        // never exceeds capacity
        b.refill(10_000 * MS);
        assert_eq!(b.tokens(), 10_000.0);
        // small rates still get a sane minimum burst
        assert_eq!(burst_for(1_000), MIN_BURST_BYTES);
        assert_eq!(queue_limit_for(1_000), MIN_QUEUE_BYTES);
        assert_eq!(queue_limit_for(10_000_000), 2_500_000);
    }

    #[test]
    fn ns_until_ready_math() {
        let mut b = TokenBucket::new(1_000_000, 0); // 1 MB/s
        b.consume(100_000 + 999); // capacity 100_000 → -999
        let ns = b.ns_until_ready();
        // (999 + 1) bytes at 1 MB/s = 1 ms
        assert_eq!(ns, MS);
        b.refill(ns);
        assert!(b.ready());
    }

    #[test]
    fn long_run_rate_is_exact() {
        // Offer 1500-byte packets as fast as possible for 10 s at 200 KB/s.
        let rate = 200_000u64;
        let mut q: ShapedQueue<usize> = ShapedQueue::new(rate, 0);
        let mut sent = 0usize;
        let mut out = Vec::new();
        let tick = MS; // 1 ms pacer
        let mut next_id = 0usize;
        for t in 0..10_000u64 {
            let now = t * tick;
            // offer 4 packets per ms (~6 MB/s offered)
            for _ in 0..4 {
                match q.admit(1500, next_id, now) {
                    Admit::Send(_) => sent += 1500,
                    Admit::Queued | Admit::Dropped(_) => {}
                }
                next_id += 1;
            }
            out.clear();
            q.release(now, &mut out);
            sent += out.len() * 1500;
        }
        let expected = rate as f64 * 10.0 + burst_for(rate);
        let err = (sent as f64 - expected).abs() / expected;
        assert!(err < 0.01, "sent {sent}, expected ≈ {expected}");
        assert!(q.dropped_pkts > 0, "offered load far above the limit must tail-drop");
        assert!(q.queued_bytes() <= queue_limit_for(rate));
    }

    #[test]
    fn fifo_order_and_no_overtaking() {
        let mut q: ShapedQueue<u32> = ShapedQueue::new(10_000, 0);
        // drain the burst
        assert!(matches!(q.admit(20_000, 0, 0), Admit::Send(0)));
        for i in 1..=5 {
            assert!(matches!(q.admit(100, i, 0), Admit::Queued));
        }
        // Even once tokens are back, a new packet must queue behind the backlog.
        let later = 3_000 * MS;
        assert!(matches!(q.admit(100, 6, later), Admit::Queued));
        let mut out = Vec::new();
        q.release(later, &mut out);
        assert_eq!(out, vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn tail_drop_beyond_limit() {
        let mut q: ShapedQueue<u32> = ShapedQueue::new(1_000, 0);
        assert!(matches!(q.admit(10_000, 0, 0), Admit::Send(_))); // into debt
        let mut queued = 0;
        let mut dropped = 0;
        for i in 0..100 {
            match q.admit(1_000, i, 0) {
                Admit::Queued => queued += 1,
                Admit::Dropped(_) => dropped += 1,
                Admit::Send(_) => panic!("must not send while in debt"),
            }
        }
        assert_eq!(queued, MIN_QUEUE_BYTES / 1_000);
        assert_eq!(dropped, 100 - queued);
        assert_eq!(q.dropped_bytes, dropped as u64 * 1_000);
    }

    #[test]
    fn shaper_limits_lifecycle() {
        let mut s: Shaper<(u32, bool), u32> = Shaper::default();
        let mut flush = Vec::new();
        let mut limits = HashMap::new();
        limits.insert((1, true), 1_000u64);
        s.set_limits(&limits, 0, &mut flush);
        assert!(s.has(&(1, true)));
        // unknown key → straight through
        assert!(matches!(s.admit(&(2, true), 100, 9, 0), Admit::Send(9)));
        assert!(matches!(s.admit(&(1, true), 50_000, 1, 0), Admit::Send(1)));
        assert!(matches!(s.admit(&(1, true), 500, 2, 0), Admit::Queued));
        assert_eq!(s.queued_packets(), 1);
        assert!(s.next_ready_ns().unwrap() > 0);
        // rate change keeps the queue
        limits.insert((1, true), 5_000);
        s.set_limits(&limits, 0, &mut flush);
        assert!(flush.is_empty());
        assert_eq!(s.queued_packets(), 1);
        // removing the limit flushes queued packets for immediate sending
        s.set_limits(&HashMap::new(), 0, &mut flush);
        assert_eq!(flush, vec![2]);
        assert_eq!(s.queued_packets(), 0);
    }
}
