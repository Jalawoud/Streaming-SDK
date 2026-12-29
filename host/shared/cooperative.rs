//! Cooperative extension points for linked Rust code. A provider owns its points,
//! chooses their types and publishes only registration methods to dependents.
//! The embedding loader supplies identity, scope and priority. A point is local
//! to its owner instance. No global namespace, feature switch or OS grant.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Before,
    After,
    Main,
}

/// Higher priority runs first. Ties use stable identity, never discovery order.
/// A key is chosen by the operation owner (slot, key chord, application, ...).
pub struct Binding<K> {
    id: String,
    priority: i32,
    stage: Stage,
    key: Option<K>,
    lease: Lease,
}

impl<K> Binding<K> {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            priority: 0,
            stage: Stage::Main,
            key: None,
            lease: Lease::default(),
        }
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }
    pub fn only(mut self, key: K) -> Self {
        self.key = Some(key);
        self
    }
    pub fn lease(mut self, lease: Lease) -> Self {
        self.lease = lease;
        self
    }
}

/// Explicit withdrawal affects all registrations sharing the lease.
/// Already executing callbacks cannot be interrupted.
#[derive(Clone, Default)]
pub struct Lease(Arc<Status>);
#[derive(Default)]
struct Status {
    revoked: AtomicBool,
    missed: AtomicU64,
    failures: AtomicU64,
}
impl Lease {
    pub fn revoke(&self) {
        self.0.revoked.store(true, Ordering::Release);
    }
    pub fn active(&self) -> bool {
        !self.0.revoked.load(Ordering::Acquire)
    }
    pub fn missed(&self) -> u64 {
        self.0.missed.load(Ordering::Relaxed)
    }
    pub fn failures(&self) -> u64 {
        self.0.failures.load(Ordering::Relaxed)
    }
    fn failed(&self) {
        self.0.failures.fetch_add(1, Ordering::Relaxed);
    }
    fn optional<T>(&self, run: impl FnOnce() -> T) -> Option<T> {
        if !self.active() {
            return None;
        }
        match catch_unwind(AssertUnwindSafe(run)) {
            Ok(value) if self.active() => Some(value),
            Ok(_) => None,
            Err(_) => {
                self.failed();
                self.revoke();
                None
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegistrationError {
    InvalidId,
    Duplicate,
    Conflict,
    Full,
    InvalidCapacity,
    Worker,
}
impl std::fmt::Display for RegistrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "hook registration failed ({self:?})")
    }
}
impl std::error::Error for RegistrationError {}
pub type Registration = Result<Lease, RegistrationError>;

struct Entries<K, F>(Vec<(Binding<K>, F)>);
impl<K, F> Default for Entries<K, F> {
    fn default() -> Self {
        Self(Vec::new())
    }
}
impl<K: Eq, F> Entries<K, F> {
    fn insert(&mut self, b: Binding<K>, callback: F, exclusive: bool) -> Registration {
        if b.id.is_empty()
            || b.id.len() > 128
            || !b
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
        {
            return Err(RegistrationError::InvalidId);
        }
        self.0.retain(|(entry, _)| entry.lease.active());
        for (entry, _) in &self.0 {
            let overlap = entry.key.is_none() || b.key.is_none() || entry.key == b.key;
            if overlap && entry.id == b.id && entry.stage == b.stage {
                return Err(RegistrationError::Duplicate);
            }
            if exclusive && overlap {
                return Err(RegistrationError::Conflict);
            }
        }
        if self.0.len() >= 64 {
            return Err(RegistrationError::Full);
        }
        let handle = b.lease.clone();
        self.0.push((b, callback));
        self.0.sort_by(|(a, _), (b, _)| {
            b.priority
                .cmp(&a.priority)
                .then(a.id.cmp(&b.id))
                .then(a.stage.cmp(&b.stage))
        });
        Ok(handle)
    }
    fn matching<'a>(&'a self, key: &'a K) -> impl Iterator<Item = (&'a Binding<K>, &'a F)> {
        self.0
            .iter()
            .filter(move |(b, _)| b.lease.active() && b.key.as_ref().is_none_or(|k| k == key))
            .map(|(b, f)| (b, f))
    }
}

type Handler<K, I, O> = Box<dyn Fn(&K, &I) -> Option<O> + Send + Sync>;
/// Typed, owner-defined broadcast or pipeline. None means abstain.
/// Do not pass this dispatch handle to untrusted workers.
pub struct Point<K, I, O> {
    entries: Entries<K, Handler<K, I, O>>,
}
impl<K, I, O> Default for Point<K, I, O> {
    fn default() -> Self {
        Self {
            entries: Entries::default(),
        }
    }
}
pub type Transform<K, T> = Point<K, T, T>;
impl<K: Eq, I, O> Point<K, I, O> {
    pub fn is_empty(&self) -> bool {
        self.entries.0.is_empty()
    }
    pub fn active(&self, key: &K) -> bool {
        self.entries.matching(key).next().is_some()
    }
    pub fn contribute(
        &mut self,
        b: Binding<K>,
        f: impl Fn(&K, &I) -> Option<O> + Send + Sync + 'static,
    ) -> Registration {
        self.entries.insert(b, Box::new(f), false)
    }
    pub fn suggest(
        &mut self,
        b: Binding<K>,
        f: impl Fn(&K, &I) -> Option<O> + Send + Sync + 'static,
    ) -> Registration {
        self.contribute(b, f)
    }
    /// The owning plugin supplies the reducer, including any conflict policy.
    pub fn fold<A>(
        &self,
        key: &K,
        input: &I,
        mut state: A,
        mut reduce: impl FnMut(A, &str, O) -> A,
    ) -> A {
        for (b, f) in self.entries.matching(key) {
            if let Some(value) = b.lease.optional(|| f(key, input)).flatten() {
                state = reduce(state, &b.id, value);
            }
        }
        state
    }
    /// Deliver an action back to the contributor named by the owner.
    /// Only the matching binding can see or answer this request.
    pub fn invoke(&self, id: &str, key: &K, input: &I) -> Option<O> {
        let (binding, f) = self.entries.matching(key).find(|(b, _)| b.id == id)?;
        binding.lease.optional(|| f(key, input)).flatten()
    }
    pub fn collect(&self, key: &K, input: &I) -> Vec<O> {
        self.fold(key, input, Vec::new(), |mut out, _, v| {
            out.push(v);
            out
        })
    }
    /// Apply an owner-approved edit with ancillary output to the evolving input.
    pub fn cascade(&self, key: &K, value: &mut I, mut accept: impl FnMut(&I, O) -> Option<I>) {
        for (b, f) in self.entries.matching(key) {
            if let Some(edit) = b.lease.optional(|| f(key, value)).flatten() {
                if let Some(new) = accept(value, edit) {
                    *value = new
                } else {
                    b.lease.failed()
                }
            }
        }
    }
    pub fn first(&self, key: &K, input: &I, mut valid: impl FnMut(&O) -> bool) -> Option<O> {
        for (b, f) in self.entries.matching(key) {
            if let Some(value) = b.lease.optional(|| f(key, input)).flatten() {
                if valid(&value) {
                    return Some(value);
                }
                b.lease.failed();
            }
        }
        None
    }
}
impl<K: Eq, T> Point<K, T, T> {
    pub fn transform(
        &mut self,
        b: Binding<K>,
        f: impl Fn(&K, &T) -> Option<T> + Send + Sync + 'static,
    ) -> Registration {
        self.contribute(b, f)
    }
    /// Each handler sees the last accepted value. Invalid contributions
    /// never reach later handlers. The empty path performs no allocation.
    pub fn apply(&self, key: &K, value: &mut T, mut valid: impl FnMut(&T, &T) -> bool) {
        for (b, f) in self.entries.matching(key) {
            if let Some(new) = b.lease.optional(|| f(key, value)).flatten() {
                if valid(value, &new) {
                    *value = new
                } else {
                    b.lease.failed()
                }
            }
        }
    }
    pub fn decorate(
        &mut self,
        b: Binding<K>,
        f: impl Fn(&K, &mut T) + Send + Sync + 'static,
    ) -> Registration
    where
        T: Clone,
    {
        self.transform(b, move |k, v| {
            let mut candidate = v.clone();
            f(k, &mut candidate);
            Some(candidate)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits<T> {
    pub min: T,
    pub max: T,
    pub preferred: Option<T>,
}
impl<T: Ord + Copy> Limits<T> {
    pub fn new(min: T, max: T) -> Option<Self> {
        (min <= max).then_some(Self {
            min,
            max,
            preferred: None,
        })
    }
    /// Disjoint or inverted proposals are rejected as a unit. The first
    /// preference wins within the intersection of all accepted limits.
    pub fn include(&mut self, other: Self) -> bool {
        let min = self.min.max(other.min);
        let max = self.max.min(other.max);
        if min > max
            || other
                .preferred
                .is_some_and(|p| p < other.min || p > other.max)
        {
            return false;
        }
        self.min = min;
        self.max = max;
        self.preferred = self.preferred.or(other.preferred);
        true
    }
    pub fn resolve(self, default: T) -> T {
        if self.min > self.max {
            return default;
        }
        self.preferred.unwrap_or(default).clamp(self.min, self.max)
    }
}
pub type Constraints<K, I, T> = Point<K, I, Limits<T>>;
impl<K: Eq, I, T: Ord + Copy> Point<K, I, Limits<T>> {
    pub fn constrain(
        &mut self,
        b: Binding<K>,
        f: impl Fn(&K, &I) -> Option<Limits<T>> + Send + Sync + 'static,
    ) -> Registration {
        self.contribute(b, f)
    }
    pub fn limits(&self, key: &K, input: &I, mut allowed: Limits<T>) -> Limits<T> {
        for (b, f) in self.entries.matching(key) {
            if let Some(value) = b.lease.optional(|| f(key, input)).flatten()
                && !allowed.include(value)
            {
                b.lease.failed()
            }
        }
        allowed
    }
}

/// One bounded mailbox per observer. Slow listeners lose only their own
/// samples. Dropping the owner closes intake without waiting for callbacks.
pub struct Observers<K, T>(Entries<K, mpsc::SyncSender<(K, T)>>);
impl<K, T> Default for Observers<K, T> {
    fn default() -> Self {
        Self(Entries::default())
    }
}
impl<K: Eq + Clone + Send + 'static, T: Clone + Send + 'static> Observers<K, T> {
    pub fn observe(
        &mut self,
        b: Binding<K>,
        capacity: usize,
        mut f: impl FnMut(K, T) + Send + 'static,
    ) -> Registration {
        if !(1..=256).contains(&capacity) {
            return Err(RegistrationError::InvalidCapacity);
        }
        let (send, recv) = mpsc::sync_channel(capacity);
        let lease = self.0.insert(b, send, false)?;
        let worker = lease.clone();
        if std::thread::Builder::new()
            .name("sdk-observer".into())
            .spawn(move || {
                // Revocation must also retire an idle listener when the owner
                // lives for the lifetime of the process.
                while worker.active() {
                    match recv.recv_timeout(std::time::Duration::from_secs(1)) {
                        Ok((key, event)) => {
                            worker.optional(|| f(key, event));
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .is_err()
        {
            lease.revoke();
            return Err(RegistrationError::Worker);
        }
        Ok(lease)
    }
    pub fn active(&self, key: &K) -> bool {
        self.0.matching(key).next().is_some()
    }
    pub fn publish(&self, key: &K, value: &T) {
        for (b, sender) in self.0.matching(key) {
            if sender.try_send((key.clone(), value.clone())).is_err() {
                b.lease.0.missed.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// One-use continuation for owner-defined synchronous operations. Returning
/// None declines a call. Once a layer forwards it cannot call the provider again.
pub type Next<'a, O> = Box<dyn FnOnce() -> Option<O> + 'a>;
type Around<K, I, O> = Box<dyn Fn(&K, &I, Next<'_, O>) -> Option<O> + Send + Sync>;
/// For trusted linked implementations. Before/after callbacks are synchronous.
/// Base calls and middleware propagate failures. Fallback is offered only on
/// explicit absence and must also be authorized by the owner for this call.
pub struct Operation<K, I, O> {
    layers: Entries<K, Around<K, I, O>>,
    replacements: Entries<K, Handler<K, I, O>>,
    defaults: Point<K, I, O>,
    alternatives: Point<K, I, O>,
}
impl<K, I, O> Default for Operation<K, I, O> {
    fn default() -> Self {
        Self {
            layers: Entries::default(),
            replacements: Entries::default(),
            defaults: Point::default(),
            alternatives: Point::default(),
        }
    }
}
impl<K: Eq, I, O> Operation<K, I, O> {
    pub fn around(
        &mut self,
        b: Binding<K>,
        f: impl Fn(&K, &I, Next<'_, O>) -> Option<O> + Send + Sync + 'static,
    ) -> Registration {
        self.layers.insert(b, Box::new(f), false)
    }
    pub fn before(
        &mut self,
        mut b: Binding<K>,
        f: impl Fn(&K, &I) + Send + Sync + 'static,
    ) -> Registration {
        let lease = b.lease.clone();
        b.stage = Stage::Before;
        self.around(b, move |k, i, next| {
            lease.optional(|| f(k, i));
            next()
        })
    }
    pub fn after(
        &mut self,
        mut b: Binding<K>,
        f: impl Fn(&K, &I, Option<&O>) + Send + Sync + 'static,
    ) -> Registration {
        let lease = b.lease.clone();
        b.stage = Stage::After;
        self.around(b, move |k, i, next| {
            let output = next();
            lease.optional(|| f(k, i, output.as_ref()));
            output
        })
    }
    pub fn provide_default(
        &mut self,
        b: Binding<K>,
        f: impl Fn(&K, &I) -> Option<O> + Send + Sync + 'static,
    ) -> Registration {
        self.defaults.contribute(b, f)
    }
    pub fn fallback(
        &mut self,
        b: Binding<K>,
        f: impl Fn(&K, &I) -> Option<O> + Send + Sync + 'static,
    ) -> Registration {
        self.alternatives.contribute(b, f)
    }
    pub fn replace(
        &mut self,
        b: Binding<K>,
        f: impl Fn(&K, &I) -> Option<O> + Send + Sync + 'static,
    ) -> Registration {
        self.replacements.insert(b, Box::new(f), true)
    }
    pub fn call(
        &self,
        key: &K,
        input: &I,
        base: Option<Next<'_, O>>,
        allow_fallback: impl FnOnce() -> bool,
    ) -> Option<O> {
        let terminal: Next<'_, O> = Box::new(move || {
            let value = if let Some((_, f)) = self.replacements.matching(key).next() {
                f(key, input)
            } else if let Some(run) = base {
                run()
            } else {
                self.defaults.first(key, input, |_| true)
            };
            value.or_else(|| {
                if allow_fallback() {
                    self.alternatives.first(key, input, |_| true)
                } else {
                    None
                }
            })
        });
        let mut next = terminal;
        for (b, layer) in self.layers.0.iter().rev() {
            if b.key.as_ref().is_none_or(|k| k == key) {
                next = Box::new(move || {
                    if b.lease.active() {
                        layer(key, input, next)
                    } else {
                        next()
                    }
                });
            }
        }
        next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn only_overlapping_replacements_conflict() {
        let mut call = Operation::<u8, (), i32>::default();
        call.provide_default(Binding::new("ordinary"), |_, _| Some(2))
            .unwrap();
        call.fallback(Binding::new("backup"), |_, _| Some(3))
            .unwrap();
        let first = call
            .replace(Binding::new("one").only(1), |_, _| Some(11))
            .unwrap();
        call.replace(Binding::new("two").only(2), |_, _| Some(12))
            .unwrap();
        assert!(matches!(
            call.replace(Binding::new("all"), |_, _| None),
            Err(RegistrationError::Conflict)
        ));
        assert_eq!(call.call(&1, &(), None, || false), Some(11));
        assert_eq!(call.call(&2, &(), None, || false), Some(12));
        first.revoke();
        assert_eq!(call.call(&1, &(), None, || false), Some(2));
        assert_eq!(call.call(&1, &(), Some(Box::new(|| None)), || false), None);
        assert_eq!(
            call.call(&1, &(), Some(Box::new(|| None)), || true),
            Some(3)
        );
    }
    #[test]
    fn layers_are_ordered_and_forward_once() {
        let mut op = Operation::<(), (), i32>::default();
        let (tx, rx) = mpsc::channel();
        let post = tx.clone();
        op.after(Binding::new("outer").priority(4), move |_, _, answer| {
            post.send(*answer.unwrap()).unwrap()
        })
        .unwrap();
        op.before(Binding::new("outer"), move |_, _| tx.send(9).unwrap())
            .unwrap();
        op.around(Binding::new("wrap"), |_, _, next| Some(next()? + 2))
            .unwrap();
        assert_eq!(
            op.call(&(), &(), Some(Box::new(|| Some(1))), || false),
            Some(3)
        );
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![9, 3]);
    }
    #[test]
    fn invalid_panicking_and_withdrawn_edits_never_reach_the_next_layer() {
        let mut point = Transform::<u8, i32>::default();
        let lease = Lease::default();
        point
            .transform(
                Binding::new("first").lease(lease.clone()).priority(5),
                move |_, _| {
                    lease.revoke();
                    Some(100)
                },
            )
            .unwrap();
        let bad = point.transform(Binding::new("a"), |_, _| Some(-1)).unwrap();
        let broken = point
            .transform(Binding::new("b"), |_, _| panic!("fixture"))
            .unwrap();
        point
            .decorate(Binding::new("z").only(1), |_, n| *n += 1)
            .unwrap();
        point
            .transform(Binding::new("c"), |_, n| Some(2 * n))
            .unwrap();
        assert!(matches!(
            point.transform(Binding::new("z"), |_, _| None),
            Err(RegistrationError::Duplicate)
        ));
        let mut value = 3;
        point.apply(&1, &mut value, |_, n| *n > 0);
        assert_eq!(value, 7);
        assert_eq!(bad.failures(), 1);
        assert!(!broken.active());
    }
    #[test]
    fn bounded_listener_loses_only_its_own_samples() {
        let mut point = Observers::<(), u32>::default();
        let (started, waiting) = mpsc::channel();
        let (resume, blocked) = mpsc::channel();
        let slow = point
            .observe(Binding::new("slow"), 1, move |_, _| {
                let _ = started.send(());
                let _ = blocked.recv_timeout(Duration::from_secs(5));
            })
            .unwrap();
        let (send, recv) = mpsc::channel();
        point
            .observe(Binding::new("fast"), 4, move |_, v| send.send(v).unwrap())
            .unwrap();
        point.publish(&(), &1);
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        point.publish(&(), &2);
        point.publish(&(), &3);
        assert_eq!(slow.missed(), 1);
        for n in 1..=3 {
            assert_eq!(recv.recv_timeout(Duration::from_secs(2)).unwrap(), n)
        }
        slow.revoke();
        resume.send(()).unwrap();
    }
}
