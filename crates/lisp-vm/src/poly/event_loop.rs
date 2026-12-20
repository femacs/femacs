#![forbid(unsafe_code)]
//! Cooperative event loop: microtask queue (`PVEC_MICROTASK_CONT`), `Promise`
//! state machine (`PVEC_PROMISE`), structured `AsyncScope` (`PVEC_ASYNC_SCOPE`),
//! and macrotask/timer scheduling.

use std::collections::{HashMap, VecDeque};

use super::interp::PolyValue;

/// Lifecycle state of a JS/Eliscript `Promise`.
#[derive(Clone, Debug)]
pub enum PromiseState {
    Pending,
    Fulfilled(PolyValue),
    Rejected(PolyValue),
}

/// Reaction handler attached via `.then` / `.catch`.
#[derive(Clone, Debug)]
pub struct PromiseReaction {
    pub child_id: u64,
    pub on_fulfilled: Option<String>,
    pub on_rejected: Option<String>,
}

/// Entry stored for a `PVEC_PROMISE`.
#[derive(Clone, Debug)]
pub struct PromiseRecord {
    pub id: u64,
    pub state: PromiseState,
    pub reactions: Vec<PromiseReaction>,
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
    pub payload: PolyValue,
    pub is_reject: bool,
}

/// Scheduled timer/macrotask entry.
#[derive(Clone, Debug)]
pub struct TimerTask {
    pub id: u64,
    pub delay_ms: u64,
    pub label: String,
    pub cancelled: bool,
}

/// Per-isolate cooperative event loop state.
#[derive(Clone, Debug, Default)]
pub struct EventLoopState {
    next_id: u64,
    pub promises: HashMap<u64, PromiseRecord>,
    pub scopes: HashMap<u64, AsyncScopeRecord>,
    pub microtasks: VecDeque<Microtask>,
    pub timers: Vec<TimerTask>,
    pub microtasks_drained: u64,
    pub macrotasks_drained: u64,
}

impl EventLoopState {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            ..Self::default()
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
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
            },
        );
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
                payload: value.clone(),
                is_reject: false,
            });
        }
        true
    }

    /// Reject a promise and enqueue microtasks for all registered reactions.
    pub fn reject_promise(&mut self, id: u64, reason: PolyValue) -> bool {
        let reactions = match self.promises.get_mut(&id) {
            Some(p) if matches!(p.state, PromiseState::Pending) => {
                p.state = PromiseState::Rejected(reason.clone());
                std::mem::take(&mut p.reactions)
            }
            _ => return false,
        };
        for r in reactions {
            let tid = self.alloc_id();
            self.microtasks.push_back(Microtask {
                id: tid,
                label: r.on_rejected.unwrap_or_else(|| "catch".to_string()),
                target_promise: Some(r.child_id),
                payload: reason.clone(),
                is_reject: true,
            });
        }
        true
    }

    /// Attach a `.then` reaction returning the derived child promise id.
    pub fn then_promise(
        &mut self,
        parent_id: u64,
        on_fulfilled: Option<String>,
        on_rejected: Option<String>,
    ) -> u64 {
        let child_id = self.create_promise();
        let immediate = match self.promises.get_mut(&parent_id) {
            Some(p) => match &p.state {
                PromiseState::Pending => {
                    p.reactions.push(PromiseReaction {
                        child_id,
                        on_fulfilled,
                        on_rejected,
                    });
                    None
                }
                PromiseState::Fulfilled(v) => Some((false, v.clone())),
                PromiseState::Rejected(e) => Some((true, e.clone())),
            },
            None => None,
        };
        if let Some((is_reject, payload)) = immediate {
            let tid = self.alloc_id();
            self.microtasks.push_back(Microtask {
                id: tid,
                label: "settled-then".to_string(),
                target_promise: Some(child_id),
                payload,
                is_reject,
            });
        }
        child_id
    }

    /// Enqueue a standalone microtask (`queueMicrotask`).
    pub fn queue_microtask(&mut self, label: impl Into<String>, payload: PolyValue) -> u64 {
        let id = self.alloc_id();
        self.microtasks.push_back(Microtask {
            id,
            label: label.into(),
            target_promise: None,
            payload,
            is_reject: false,
        });
        id
    }

    /// Create a structured concurrency `AsyncScope`.
    pub fn create_scope(&mut self, label: impl Into<String>, parent: Option<u64>) -> u64 {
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

    /// Cancel an `AsyncScope` and recursively cancel all descendant scopes and pending promises.
    pub fn cancel_scope(&mut self, id: u64) -> usize {
        let mut stack = vec![id];
        let mut cancelled_count = 0usize;
        while let Some(sid) = stack.pop() {
            let (children, promises) = match self.scopes.get_mut(&sid) {
                Some(sc) if !sc.cancelled => {
                    sc.cancelled = true;
                    cancelled_count += 1;
                    (sc.children.clone(), sc.pending_promises.clone())
                }
                _ => continue,
            };
            for pid in promises {
                let _ = self.reject_promise(
                    pid,
                    PolyValue::Str(super::string::PolyString::flat("AbortError: AsyncScope cancelled")),
                );
            }
            stack.extend(children);
        }
        cancelled_count
    }

    /// Schedule a macrotask timer (`setTimeout`).
    pub fn set_timeout(&mut self, delay_ms: u64, label: impl Into<String>) -> u64 {
        let id = self.alloc_id();
        self.timers.push(TimerTask {
            id,
            delay_ms,
            label: label.into(),
            cancelled: false,
        });
        id
    }

    pub fn clear_timeout(&mut self, id: u64) -> bool {
        if let Some(t) = self.timers.iter_mut().find(|t| t.id == id) {
            t.cancelled = true;
            true
        } else {
            false
        }
    }

    /// Drain all queued microtasks, forwarding settlements to chained child promises.
    pub fn drain_microtasks(&mut self) -> Vec<Microtask> {
        let mut executed = Vec::new();
        while let Some(mt) = self.microtasks.pop_front() {
            if let Some(child_id) = mt.target_promise {
                if mt.is_reject {
                    let _ = self.reject_promise(child_id, mt.payload.clone());
                } else {
                    let _ = self.resolve_promise(child_id, mt.payload.clone());
                }
            }
            self.microtasks_drained += 1;
            executed.push(mt);
        }
        executed
    }

    /// Drain microtasks and due macrotask timers until idle.
    pub fn run_until_idle(&mut self) -> (usize, usize) {
        let mut mt_count = 0usize;
        let mut timer_count = 0usize;
        mt_count += self.drain_microtasks().len();
        let timers = std::mem::take(&mut self.timers);
        for t in timers {
            if !t.cancelled {
                self.macrotasks_drained += 1;
                timer_count += 1;
                mt_count += self.drain_microtasks().len();
            }
        }
        (mt_count, timer_count)
    }

    /// Read the current state of a promise.
    pub fn promise_state(&self, id: u64) -> Option<&PromiseState> {
        self.promises.get(&id).map(|p| &p.state)
    }
}
