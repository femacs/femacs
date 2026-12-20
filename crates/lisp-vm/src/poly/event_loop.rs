#![forbid(unsafe_code)]
//! Cooperative event loop: microtask queue (`PVEC_MICROTASK_CONT`), `Promise`
//! state machine (`PVEC_PROMISE`), structured `AsyncScope` (`PVEC_ASYNC_SCOPE`),
//! unhandled rejection tracking, and timer scheduling.

use std::collections::{HashMap, VecDeque};

use super::interp::PolyValue;

/// Lifecycle state of a JS/Eliscript `Promise`.
#[derive(Clone, Debug)]
pub enum PromiseState {
    Pending,
    Fulfilled(PolyValue),
    Rejected(PolyValue),
}

/// Reaction handler attached via `.then` / `.catch` / `.finally`.
#[derive(Clone, Debug)]
pub struct PromiseReaction {
    pub child_id: u64,
    pub on_fulfilled: Option<String>,
    pub on_rejected: Option<String>,
    pub on_fulfilled_val: Option<PolyValue>,
    pub on_rejected_val: Option<PolyValue>,
    pub is_finally: bool,
}

/// Entry stored for a `PVEC_PROMISE`.
#[derive(Clone, Debug)]
pub struct PromiseRecord {
    pub id: u64,
    pub state: PromiseState,
    pub reactions: Vec<PromiseReaction>,
    pub handled: bool,
}

/// Structured concurrency scope with cascading cancellation (`PVEC_ASYNC_SCOPE`).
#[derive(Clone, Debug)]
pub struct AsyncScopeRecord {
    pub id: u64,
    pub label: String,
    pub parent: Option<u64>,
    pub cancelled: bool,
    pub children: Vec<u64>,
    pub pending_promises: Vec<u64>,
}

/// Queued microtask continuation (`PVEC_MICROTASK_CONT`).
#[derive(Clone, Debug)]
pub struct Microtask {
    pub id: u64,
    pub label: String,
    pub target_promise: Option<u64>,
    pub callback: Option<PolyValue>,
    pub payload: PolyValue,
    pub is_reject: bool,
    pub is_finally: bool,
}

/// Scheduled timer/macrotask entry.
#[derive(Clone, Debug)]
pub struct TimerTask {
    pub id: u64,
    pub fire_at_ms: u64,
    pub delay_ms: u64,
    pub interval: bool,
    pub label: String,
    pub callback: Option<PolyValue>,
    pub cancelled: bool,
}

/// Per-isolate cooperative event loop state.
#[derive(Clone, Debug, Default)]
pub struct EventLoopState {
    next_id: u64,
    now_ms: u64,
    pub promises: HashMap<u64, PromiseRecord>,
    pub scopes: HashMap<u64, AsyncScopeRecord>,
    pub microtasks: VecDeque<Microtask>,
    pub timers: Vec<TimerTask>,
    pub unhandled_rejections: Vec<(u64, PolyValue)>,
    pub microtasks_drained: u64,
    pub macrotasks_drained: u64,
}

impl EventLoopState {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            now_ms: 0,
            ..Self::default()
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    #[inline]
    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    /// Advance the virtual monotonic clock by `delta_ms`.
    pub fn advance_clock(&mut self, delta_ms: u64) {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
    }

    /// Create a new pending promise and return its id.
    pub fn create_promise(&mut self) -> u64 {
        let id = self.alloc_id();
        self.promises.insert(
            id,
            PromiseRecord {
                id,
                state: PromiseState::Pending,
                reactions: Vec::new(),
                handled: false,
            },
        );
        id
    }

    /// Create an already-fulfilled promise (`Promise.resolve(value)`).
    pub fn resolved_promise(&mut self, value: PolyValue) -> u64 {
        let id = self.create_promise();
        self.resolve_promise(id, value);
        id
    }

    /// Create an already-rejected promise (`Promise.reject(reason)`).
    pub fn rejected_promise(&mut self, reason: PolyValue) -> u64 {
        let id = self.create_promise();
        self.reject_promise(id, reason);
        id
    }

    /// Resolve a promise and enqueue microtasks for all registered reactions.
    pub fn resolve_promise(&mut self, id: u64, value: PolyValue) -> bool {
        let reactions = match self.promises.get_mut(&id) {
            Some(p) if matches!(p.state, PromiseState::Pending) => {
                p.state = PromiseState::Fulfilled(value.clone());
                std::mem::take(&mut p.reactions)
            }
            _ => return false,
        };
        for r in reactions {
            let tid = self.alloc_id();
            self.microtasks.push_back(Microtask {
                id: tid,
                label: r.on_fulfilled.unwrap_or_else(|| "then".to_string()),
                target_promise: Some(r.child_id),
                callback: r.on_fulfilled_val,
                payload: value.clone(),
                is_reject: false,
                is_finally: r.is_finally,
            });
        }
        true
    }

    /// Reject a promise and enqueue rejection microtasks for all registered reactions.
    pub fn reject_promise(&mut self, id: u64, reason: PolyValue) -> bool {
        let (reactions, handled) = match self.promises.get_mut(&id) {
            Some(p) if matches!(p.state, PromiseState::Pending) => {
                p.state = PromiseState::Rejected(reason.clone());
                let h = p.handled || !p.reactions.is_empty();
                p.handled = h;
                (std::mem::take(&mut p.reactions), h)
            }
            _ => return false,
        };
        if !handled {
            self.unhandled_rejections.push((id, reason.clone()));
        }
        for r in reactions {
            let tid = self.alloc_id();
            self.microtasks.push_back(Microtask {
                id: tid,
                label: r.on_rejected.unwrap_or_else(|| "catch".to_string()),
                target_promise: Some(r.child_id),
                callback: r.on_rejected_val,
                payload: reason.clone(),
                is_reject: true,
                is_finally: r.is_finally,
            });
        }
        true
    }

    /// Register a `.then` reaction on `parent_id`, returning the chained child promise id.
    pub fn then(
        &mut self,
        parent_id: u64,
        on_fulfilled: Option<String>,
        on_rejected: Option<String>,
    ) -> u64 {
        self.then_values(parent_id, on_fulfilled, on_rejected, None, None, false)
    }

    /// Register callable `.then`/`.catch`/`.finally` reactions on `parent_id`.
    pub fn then_values(
        &mut self,
        parent_id: u64,
        on_fulfilled: Option<String>,
        on_rejected: Option<String>,
        on_fulfilled_val: Option<PolyValue>,
        on_rejected_val: Option<PolyValue>,
        is_finally: bool,
    ) -> u64 {
        let child_id = self.create_promise();
        let existing_state = match self.promises.get_mut(&parent_id) {
            Some(parent) => {
                parent.handled = true;
                match &parent.state {
                    PromiseState::Pending => {
                        parent.reactions.push(PromiseReaction {
                            child_id,
                            on_fulfilled: on_fulfilled.clone(),
                            on_rejected: on_rejected.clone(),
                            on_fulfilled_val: on_fulfilled_val.clone(),
                            on_rejected_val: on_rejected_val.clone(),
                            is_finally,
                        });
                        None
                    }
                    PromiseState::Fulfilled(v) => Some((false, v.clone())),
                    PromiseState::Rejected(e) => Some((true, e.clone())),
                }
            }
            None => return child_id,
        };
        if let Some((is_reject, payload)) = existing_state {
            if is_reject {
                self.unhandled_rejections.retain(|(pid, _)| *pid != parent_id);
            }
            let tid = self.alloc_id();
            self.microtasks.push_back(Microtask {
                id: tid,
                label: if is_reject {
                    on_rejected.unwrap_or_else(|| "catch".to_string())
                } else {
                    on_fulfilled.unwrap_or_else(|| "then".to_string())
                },
                target_promise: Some(child_id),
                callback: if is_reject {
                    on_rejected_val
                } else {
                    on_fulfilled_val
                },
                payload,
                is_reject,
                is_finally,
            });
        }
        child_id
    }

    /// Queue an arbitrary microtask continuation (`queueMicrotask`).
    pub fn queue_microtask(&mut self, label: impl Into<String>, payload: PolyValue) -> u64 {
        let id = self.alloc_id();
        self.microtasks.push_back(Microtask {
            id,
            label: label.into(),
            target_promise: None,
            callback: None,
            payload,
            is_reject: false,
            is_finally: false,
        });
        id
    }

    /// Queue a callable microtask (`queueMicrotask(fn)`).
    pub fn queue_microtask_cb(&mut self, label: impl Into<String>, callback: PolyValue) -> u64 {
        let id = self.alloc_id();
        self.microtasks.push_back(Microtask {
            id,
            label: label.into(),
            target_promise: None,
            callback: Some(callback),
            payload: PolyValue::Nil,
            is_reject: false,
            is_finally: false,
        });
        id
    }

    /// `Promise.all(ids)` combinator (pure state snapshot semantics).
    pub fn promise_all(&mut self, ids: &[u64]) -> (u64, Option<Vec<PolyValue>>) {
        let out_id = self.create_promise();
        if ids.is_empty() {
            self.resolve_promise(out_id, PolyValue::Nil);
            return (out_id, Some(Vec::new()));
        }
        let mut results = Vec::with_capacity(ids.len());
        let mut all_ready = true;
        for &pid in ids {
            match self.promises.get(&pid).map(|p| &p.state) {
                Some(PromiseState::Fulfilled(v)) => results.push(v.clone()),
                Some(PromiseState::Rejected(e)) => {
                    let err = e.clone();
                    self.reject_promise(out_id, err);
                    return (out_id, None);
                }
                _ => {
                    all_ready = false;
                }
            }
        }
        if all_ready {
            (out_id, Some(results))
        } else {
            (out_id, None)
        }
    }

    /// `Promise.race(ids)` combinator (first settled wins).
    pub fn promise_race(&mut self, ids: &[u64]) -> u64 {
        let out_id = self.create_promise();
        for &pid in ids {
            match self.promises.get(&pid).map(|p| p.state.clone()) {
                Some(PromiseState::Fulfilled(v)) => {
                    self.resolve_promise(out_id, v);
                    break;
                }
                Some(PromiseState::Rejected(e)) => {
                    self.reject_promise(out_id, e);
                    break;
                }
                _ => {}
            }
        }
        out_id
    }

    /// `Promise.allSettled(ids)` combinator returning `(fulfilled?, value)` snapshots.
    pub fn promise_all_settled(&mut self, ids: &[u64]) -> (u64, Option<Vec<(bool, PolyValue)>>) {
        let out_id = self.create_promise();
        let mut results = Vec::with_capacity(ids.len());
        for &pid in ids {
            match self.promises.get(&pid).map(|p| p.state.clone()) {
                Some(PromiseState::Fulfilled(v)) => results.push((true, v)),
                Some(PromiseState::Rejected(e)) => results.push((false, e)),
                _ => return (out_id, None),
            }
        }
        (out_id, Some(results))
    }

    /// `Promise.any(ids)` combinator (first fulfilled wins, or all rejected).
    pub fn promise_any(&mut self, ids: &[u64]) -> (u64, Option<Vec<PolyValue>>) {
        let out_id = self.create_promise();
        let mut errors = Vec::new();
        let mut pending = false;
        for &pid in ids {
            match self.promises.get(&pid).map(|p| p.state.clone()) {
                Some(PromiseState::Fulfilled(v)) => {
                    self.resolve_promise(out_id, v);
                    return (out_id, None);
                }
                Some(PromiseState::Rejected(e)) => errors.push(e),
                _ => pending = true,
            }
        }
        if !pending {
            self.reject_promise(out_id, PolyValue::Str(super::string::PolyString::flat("AggregateError: All promises were rejected")));
            return (out_id, Some(errors));
        }
        (out_id, None)
    }

    /// Drain all queued microtasks (forwarding promise states when no custom JS callback is attached).
    pub fn drain_microtasks(&mut self) -> usize {
        let mut count = 0usize;
        while let Some(task) = self.microtasks.pop_front() {
            count += 1;
            self.microtasks_drained = self.microtasks_drained.saturating_add(1);
            if let Some(target_id) = task.target_promise {
                if task.is_reject {
                    self.reject_promise(target_id, task.payload);
                } else {
                    self.resolve_promise(target_id, task.payload);
                }
            }
        }
        count
    }

    /// Pop the next microtask for execution inside the JS interpreter.
    pub fn pop_microtask(&mut self) -> Option<Microtask> {
        let task = self.microtasks.pop_front()?;
        self.microtasks_drained = self.microtasks_drained.saturating_add(1);
        Some(task)
    }

    /// Open a new structured [`AsyncScopeRecord`].
    pub fn open_scope(&mut self, label: impl Into<String>, parent: Option<u64>) -> u64 {
        let id = self.alloc_id();
        self.scopes.insert(
            id,
            AsyncScopeRecord {
                id,
                label: label.into(),
                parent,
                cancelled: false,
                children: Vec::new(),
                pending_promises: Vec::new(),
            },
        );
        if let Some(pid) = parent {
            if let Some(p) = self.scopes.get_mut(&pid) {
                p.children.push(id);
            }
        }
        id
    }

    /// Attach a promise to an `AsyncScope` so cancellation rejects it.
    pub fn attach_promise(&mut self, scope_id: u64, promise_id: u64) {
        if let Some(scope) = self.scopes.get_mut(&scope_id) {
            scope.pending_promises.push(promise_id);
        }
    }

    /// Cancel an `AsyncScope` and cascade cancellation to all descendant scopes and promises.
    pub fn cancel_scope(&mut self, scope_id: u64, reason: PolyValue) -> usize {
        let mut queue = VecDeque::new();
        queue.push_back(scope_id);
        let mut cancelled_count = 0usize;
        while let Some(sid) = queue.pop_front() {
            let (children, promises) = match self.scopes.get_mut(&sid) {
                Some(scope) if !scope.cancelled => {
                    scope.cancelled = true;
                    cancelled_count += 1;
                    (scope.children.clone(), scope.pending_promises.clone())
                }
                _ => continue,
            };
            for pid in promises {
                self.reject_promise(pid, reason.clone());
            }
            for cid in children {
                queue.push_back(cid);
            }
        }
        cancelled_count
    }

    /// True if `scope_id` has been cancelled.
    pub fn is_scope_cancelled(&self, scope_id: u64) -> bool {
        self.scopes.get(&scope_id).map(|s| s.cancelled).unwrap_or(false)
    }

    /// Schedule a macrotask timer (`setTimeout` / `setInterval`).
    pub fn schedule_timer(&mut self, delay_ms: u64, label: impl Into<String>) -> u64 {
        self.schedule_timer_cb(delay_ms, false, label, None)
    }

    /// Schedule a timer with an optional callable callback.
    pub fn schedule_timer_cb(
        &mut self,
        delay_ms: u64,
        interval: bool,
        label: impl Into<String>,
        callback: Option<PolyValue>,
    ) -> u64 {
        let id = self.alloc_id();
        self.timers.push(TimerTask {
            id,
            fire_at_ms: self.now_ms.saturating_add(delay_ms),
            delay_ms,
            interval,
            label: label.into(),
            callback,
            cancelled: false,
        });
        id
    }

    /// Cancel a pending timer (`clearTimeout` / `clearInterval`).
    pub fn cancel_timer(&mut self, id: u64) -> bool {
        if let Some(t) = self.timers.iter_mut().find(|t| t.id == id) {
            t.cancelled = true;
            return true;
        }
        false
    }

    /// Fire all ready (non-cancelled) timers in deadline order and drain microtasks after each.
    pub fn drain_timers(&mut self) -> Vec<TimerTask> {
        let mut timers = std::mem::take(&mut self.timers);
        timers.retain(|t| !t.cancelled);
        timers.sort_by_key(|t| (t.fire_at_ms, t.id));
        for t in &timers {
            if t.fire_at_ms > self.now_ms {
                self.now_ms = t.fire_at_ms;
            }
            self.macrotasks_drained = self.macrotasks_drained.saturating_add(1);
            let _ = self.drain_microtasks();
        }
        timers
    }

    /// Query promise state by id.
    pub fn promise_state(&self, id: u64) -> Option<&PromiseState> {
        self.promises.get(&id).map(|p| &p.state)
    }

    /// Extract fulfilled value if settled as fulfilled.
    pub fn promise_value(&self, id: u64) -> Option<PolyValue> {
        match self.promise_state(id) {
            Some(PromiseState::Fulfilled(v)) => Some(v.clone()),
            _ => None,
        }
    }

    /// Extract rejection reason if settled as rejected.
    pub fn promise_reason(&self, id: u64) -> Option<PolyValue> {
        match self.promise_state(id) {
            Some(PromiseState::Rejected(e)) => Some(e.clone()),
            _ => None,
        }
    }

    /// Drain and return any unhandled rejections collected so far.
    pub fn take_unhandled_rejections(&mut self) -> Vec<(u64, PolyValue)> {
        std::mem::take(&mut self.unhandled_rejections)
    }

    /// Convenience alias for `schedule_timer` matching JS `setTimeout`.
    #[inline]
    pub fn set_timeout(&mut self, delay_ms: u64, label: impl Into<String>) -> u64 {
        self.schedule_timer(delay_ms, label)
    }

    /// Drain all microtasks and ready timers, returning `(microtasks_drained, timers_drained)`.
    pub fn run_until_idle(&mut self) -> (usize, usize) {
        let mt0 = self.drain_microtasks();
        let timers = self.drain_timers();
        let mt1 = self.drain_microtasks();
        (mt0 + mt1, timers.len())
    }

    /// Return true when no microtasks or live timers remain.
    pub fn is_idle(&self) -> bool {
        self.microtasks.is_empty() && self.timers.iter().all(|t| t.cancelled)
    }
}
