//! Renderer-neutral reactive ownership and dependency semantics.
//!
//! The crate is intentionally independent of GPUI, zgx, a windowing system, and
//! a particular async executor. Backends install [`BackendHooks`] for flushing
//! and local task submission; tests can drive [`Runtime::flush`] manually.

use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::pin::Pin;
use std::rc::{Rc, Weak};

/// A local future submitted to a backend executor.
pub type LocalBoxFuture = Pin<Box<dyn Future<Output = ()> + 'static>>;

/// Cancellation ownership for a backend task.
///
/// Dropping the value must cancel or detach ownership according to the backend's
/// contract. zgx and GPUI both use cancel-on-drop task tokens for the subset
/// needed here.
pub trait TaskCancellation {}

impl TaskCancellation for () {}

/// Backend-provided scheduling and task primitives.
///
/// A runtime owns its hooks, so hooks must not own the runtime: whatever a
/// scheduled flush needs to reach it holds a [`WeakRuntime`].
pub trait BackendHooks {
    /// Requests one reactive flush. Repeated requests may be coalesced.
    fn schedule_flush(&self);

    /// Submits local work and returns its cancellation ownership.
    fn spawn_local(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation>;
}

struct NoHooks;

impl BackendHooks for NoHooks {
    fn schedule_flush(&self) {}

    fn spawn_local(&self, _future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        Box::new(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct NodeKey {
    runtime: u64,
    slot: u32,
    generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct OwnerKey {
    runtime: u64,
    slot: u32,
    generation: u32,
}

struct NodeSlot {
    generation: u32,
    owner: OwnerKey,
    type_id: TypeId,
    value: Option<Box<dyn Any>>,
    observers: Vec<u64>,
}

struct OwnerSlot {
    generation: u32,
    parent: Option<OwnerKey>,
    children: Vec<OwnerKey>,
    nodes: Vec<NodeKey>,
    observers: Vec<u64>,
    tasks: Vec<Box<dyn TaskCancellation>>,
    cleanups: Vec<Box<dyn FnOnce()>>,
    /// One value per type. Owners hold a few at most, so a scan beats hashing.
    context: Vec<(TypeId, Rc<dyn Any>)>,
    scopes: HashMap<ScopeKey, ScopeEntry>,
    scope_pass: u64,
    active: bool,
    /// Entries of `children` and `nodes` disposed since the last compaction.
    dead_children: usize,
    dead_nodes: usize,
}

/// Type-erased equality over two scope keys of the same concrete type.
type ScopeKeyEquals = fn(&dyn Any, &dyn Any) -> bool;

/// A type-erased scoped-child key stored in an owner slot.
#[derive(Clone)]
struct ScopeKey {
    hash: u64,
    value: Rc<dyn Any>,
    equals: ScopeKeyEquals,
}

impl ScopeKey {
    fn new<K: Eq + Hash + 'static>(key: K) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();

        key.hash(&mut hasher);

        Self {
            hash: hasher.finish(),
            value: Rc::new(key),
            equals: scope_key_equals::<K>,
        }
    }
}

fn scope_key_equals<K: Eq + 'static>(left: &dyn Any, right: &dyn Any) -> bool {
    left.downcast_ref::<K>()
        .zip(right.downcast_ref::<K>())
        .is_some_and(|(left, right)| left == right)
}

impl PartialEq for ScopeKey {
    fn eq(&self, other: &Self) -> bool {
        (self.equals)(&*self.value, &*other.value)
    }
}

impl Eq for ScopeKey {}

impl Hash for ScopeKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

/// A scoped child owner and the construction pass that last used it.
struct ScopeEntry {
    owner: OwnerKey,
    last_seen: u64,
}

type ObserverCallback = Rc<RefCell<dyn FnMut(&mut Runtime) -> Vec<NodeKey>>>;

struct ObserverRecord {
    owner: OwnerKey,
    callback: ObserverCallback,
    dependencies: RefCell<Vec<NodeKey>>,
    active: Cell<bool>,
    dirty: Cell<bool>,
}

type CleanupStack = Vec<Box<dyn FnOnce()>>;

struct RuntimeInner {
    identity: u64,
    nodes: RefCell<Vec<Option<NodeSlot>>>,
    owners: RefCell<Vec<Option<OwnerSlot>>>,
    /// Disposed slots awaiting reuse. Each reuse keeps the generation that
    /// disposal advanced, so earlier keys never match the new occupant.
    free_nodes: RefCell<Vec<u32>>,
    free_owners: RefCell<Vec<u32>>,
    observers: RefCell<HashMap<u64, Rc<ObserverRecord>>>,
    next_observer: Cell<u64>,
    dirty: RefCell<BTreeSet<u64>>,
    tracking: RefCell<Vec<Vec<NodeKey>>>,
    /// Cleanups registered by the running effects, with each effect's owner.
    cleanups: RefCell<Vec<(OwnerKey, CleanupStack)>>,
    flushing: Cell<bool>,
    batch_depth: Cell<usize>,
    hooks: Rc<dyn BackendHooks>,
}

impl OwnerSlot {
    fn new(generation: u32, parent: Option<OwnerKey>) -> Self {
        Self {
            generation,
            parent,
            children: Vec::new(),
            nodes: Vec::new(),
            observers: Vec::new(),
            tasks: Vec::new(),
            cleanups: Vec::new(),
            context: Vec::new(),
            scopes: HashMap::new(),
            scope_pass: 0,
            active: true,
            dead_children: 0,
            dead_nodes: 0,
        }
    }
}

impl OwnerSlot {
    fn context<T: 'static>(&self) -> Option<&Rc<dyn Any>> {
        let id = TypeId::of::<T>();

        self.context
            .iter()
            .find(|(candidate, _)| *candidate == id)
            .map(|(_, value)| value)
    }

    fn provide(&mut self, id: TypeId, value: Rc<dyn Any>) {
        match self
            .context
            .iter_mut()
            .find(|(candidate, _)| *candidate == id)
        {
            Some(entry) => entry.1 = value,
            None => {
                // Most owners that provide anything provide one value.
                self.context.reserve_exact(1);
                self.context.push((id, value));
            }
        }
    }
}

/// Counts one disposed entry of an owner's key list and drops the disposed
/// entries once they are the majority, keeping creation order at amortized
/// constant cost.
fn forget_dead<K>(keys: &mut Vec<K>, dead: &mut usize, alive: impl FnMut(&K) -> bool) {
    *dead += 1;

    if *dead * 2 > keys.len() {
        keys.retain(alive);
        *dead = 0;
    }
}

fn next_identity() -> u64 {
    thread_local! {
        static NEXT: Cell<u64> = const { Cell::new(1) };
    }

    NEXT.with(|next| {
        let identity = next.get();

        next.set(identity.wrapping_add(1).max(1));

        identity
    })
}

/// A single-threaded reactive runtime.
///
/// The runtime is deliberately `!Send` and `!Sync`. Backend executors supply
/// their local thread affinity through [`BackendHooks`].
///
/// # Lifetime
///
/// `Runtime` handles, [`Cx`] contexts and [`Subscription`]s own the runtime.
/// Its hooks do not, and neither do the effects, memos and resources it runs,
/// so whatever renders a view must keep one of those handles. Dropping the
/// last one frees every signal and cancels every task, without running the
/// cleanups of owners that were never disposed. A closure or future of your
/// own that captures a `Cx` is an owner too, until it is dropped.
pub struct Runtime {
    inner: Rc<RuntimeInner>,
}

impl Clone for Runtime {
    fn clone(&self) -> Self {
        Self {
            inner: Rc::clone(&self.inner),
        }
    }
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

/// A non-owning handle to a [`Runtime`].
///
/// A runtime owns its [`BackendHooks`], so hooks that schedule a later flush
/// must hold this instead of a `Runtime`: a strong handle would keep the
/// runtime, and everything its owners retain, alive forever. The same applies
/// to anything else the runtime itself retains.
#[derive(Clone)]
pub struct WeakRuntime {
    inner: Weak<RuntimeInner>,
}

impl WeakRuntime {
    /// Returns the runtime while any strong handle to it is still alive.
    pub fn upgrade(&self) -> Option<Runtime> {
        self.inner.upgrade().map(|inner| Runtime { inner })
    }
}

impl Runtime {
    /// Creates a runtime with no asynchronous or scheduling backend.
    /// Signal writes mark observers dirty; call [`Runtime::flush`] explicitly.
    pub fn new() -> Self {
        Self::with_hooks(NoHooks)
    }

    /// Creates a runtime using backend scheduling and task primitives.
    pub fn with_hooks(hooks: impl BackendHooks + 'static) -> Self {
        let identity = next_identity();

        let runtime = Self {
            inner: Rc::new(RuntimeInner {
                identity,
                nodes: RefCell::new(Vec::new()),
                owners: RefCell::new(Vec::new()),
                free_nodes: RefCell::new(Vec::new()),
                free_owners: RefCell::new(Vec::new()),
                observers: RefCell::new(HashMap::new()),
                next_observer: Cell::new(1),
                dirty: RefCell::new(BTreeSet::new()),
                tracking: RefCell::new(Vec::new()),
                cleanups: RefCell::new(Vec::new()),
                flushing: Cell::new(false),
                batch_depth: Cell::new(0),
                hooks: Rc::new(hooks),
            }),
        };

        runtime
            .inner
            .owners
            .borrow_mut()
            .push(Some(OwnerSlot::new(0, None)));

        runtime
    }

    /// Returns a handle that does not keep the runtime alive.
    pub fn downgrade(&self) -> WeakRuntime {
        WeakRuntime {
            inner: Rc::downgrade(&self.inner),
        }
    }

    /// Returns the application-root owner.
    pub fn root_owner(&self) -> Owner {
        Owner {
            key: OwnerKey {
                runtime: self.inner.identity,
                slot: 0,
                generation: 0,
            },
            not_send: PhantomData,
        }
    }

    /// Returns a context rooted at the application owner.
    pub fn root_cx(&self) -> Cx {
        Cx {
            runtime: self.clone(),
            owner: self.root_owner(),
        }
    }

    /// Defers observer notification until the outermost batch completes.
    pub fn batch<R>(&self, run: impl FnOnce() -> R) -> R {
        self.inner.batch_depth.set(self.inner.batch_depth.get() + 1);

        struct Guard<'a>(&'a Runtime);

        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                let inner = &self.0.inner;

                inner.batch_depth.set(inner.batch_depth.get() - 1);

                if inner.batch_depth.get() == 0 {
                    inner.hooks.schedule_flush();
                }
            }
        }

        let _guard = Guard(self);

        run()
    }

    /// Runs dirty memos, resource inputs, and effects in creation order until
    /// the runtime is clean. Writes made by observers join the same flush.
    ///
    /// A caller may be collecting reads with [`Cx::track`]: its tracking is set
    /// aside, so it neither gains the observers' reads nor loses its own.
    pub fn flush(&self) {
        if self.inner.batch_depth.get() != 0 || self.inner.flushing.replace(true) {
            return;
        }

        struct Guard<'a> {
            inner: &'a RuntimeInner,
            /// The caller's tracking, if it holds any.
            outer: Option<Vec<Vec<NodeKey>>>,
        }

        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                let mut tracking = self.inner.tracking.borrow_mut();

                match self.outer.take() {
                    Some(outer) => *tracking = outer,
                    // A panicking observer may have left a frame behind. The
                    // stack keeps its capacity for the next flush.
                    None => tracking.clear(),
                }

                self.inner.cleanups.borrow_mut().clear();
                self.inner.flushing.set(false);
            }
        }

        let outer = {
            let mut tracking = self.inner.tracking.borrow_mut();

            (!tracking.is_empty()).then(|| std::mem::take(&mut *tracking))
        };

        let _guard = Guard {
            inner: &self.inner,
            outer,
        };

        loop {
            let id = {
                let mut dirty = self.inner.dirty.borrow_mut();

                dirty.pop_first()
            };

            let Some(id) = id else {
                break;
            };

            let Some(record) = self.inner.observers.borrow().get(&id).cloned() else {
                continue;
            };

            if !record.active.get() || !record.dirty.replace(false) {
                continue;
            }

            let dependencies = (record.callback.borrow_mut())(&mut self.clone());

            let active = record.active.get()
                && self.owner_alive(record.owner)
                && self
                    .inner
                    .observers
                    .borrow()
                    .get(&id)
                    .is_some_and(|current| Rc::ptr_eq(current, &record));

            if active {
                self.replace_dependencies(id, &record, dependencies);
            }
        }
    }

    fn owner_alive(&self, owner: OwnerKey) -> bool {
        owner.runtime == self.inner.identity
            && self
                .inner
                .owners
                .borrow()
                .get(owner.slot as usize)
                .and_then(Option::as_ref)
                .is_some_and(|slot| slot.active && slot.generation == owner.generation)
    }

    fn owner_slot_mut<R>(
        &self,
        owner: OwnerKey,
        update: impl FnOnce(&mut OwnerSlot) -> R,
    ) -> Option<R> {
        if owner.runtime != self.inner.identity {
            return None;
        }

        self.inner
            .owners
            .borrow_mut()
            .get_mut(owner.slot as usize)
            .and_then(Option::as_mut)
            .filter(|slot| slot.active && slot.generation == owner.generation)
            .map(update)
    }

    fn create_owner(&self, parent: OwnerKey) -> Owner {
        let key = {
            let mut owners = self.inner.owners.borrow_mut();

            let (slot, generation) = match self.inner.free_owners.borrow_mut().pop() {
                Some(slot) => {
                    let entry = &mut owners[slot as usize];
                    let generation = entry.as_ref().map_or(0, |entry| entry.generation);

                    *entry = Some(OwnerSlot::new(generation, Some(parent)));

                    (slot, generation)
                }
                None => {
                    let slot = owners.len() as u32;

                    owners.push(Some(OwnerSlot::new(0, Some(parent))));

                    (slot, 0)
                }
            };

            OwnerKey {
                runtime: self.inner.identity,
                slot,
                generation,
            }
        };

        let _ = self.owner_slot_mut(parent, |parent| parent.children.push(key));

        Owner {
            key,
            not_send: PhantomData,
        }
    }

    /// Disposes an owner subtree. Handles into it become inert for writes and
    /// diagnose reads; tasks are cancelled and cleanups run exactly once.
    pub fn dispose_owner(&self, owner: Owner) {
        let (children, nodes, observers, tasks, cleanups) = {
            let mut owners = self.inner.owners.borrow_mut();
            let key = owner.key;

            if key.runtime != self.inner.identity {
                return;
            }

            let Some(slot) = owners
                .get_mut(key.slot as usize)
                .and_then(Option::as_mut)
                .filter(|slot| slot.active && slot.generation == key.generation)
            else {
                return;
            };

            // Inert from here on; the generation advances in `release_owner`,
            // after the subtree's cleanups have run and read their context.
            slot.active = false;

            (
                std::mem::take(&mut slot.children),
                std::mem::take(&mut slot.nodes),
                std::mem::take(&mut slot.observers),
                std::mem::take(&mut slot.tasks),
                std::mem::take(&mut slot.cleanups),
            )
        };

        drop(tasks);

        for cleanup in cleanups.into_iter().rev() {
            cleanup();
        }

        for observer in observers {
            self.remove_observer(observer);
        }

        for node in nodes {
            self.dispose_node(node);
        }

        for child in children {
            self.dispose_owner(Owner {
                key: child,
                not_send: PhantomData,
            });
        }

        self.release_owner(owner.key);
    }

    /// Frees a disposed owner's remaining storage and makes its slot reusable.
    fn release_owner(&self, key: OwnerKey) {
        // Context and scope values are dropped after the borrows end, because
        // their destructors may use the runtime.
        let (_context, _scopes) = {
            let mut owners = self.inner.owners.borrow_mut();

            let Some(slot) = owners
                .get_mut(key.slot as usize)
                .and_then(Option::as_mut)
                .filter(|slot| slot.generation == key.generation)
            else {
                return;
            };

            slot.generation = slot.generation.saturating_add(1);

            // A slot with an exhausted generation is retired, never reissued.
            if slot.generation != u32::MAX {
                self.inner.free_owners.borrow_mut().push(key.slot);
            }

            let context = std::mem::take(&mut slot.context);
            let scopes = std::mem::take(&mut slot.scopes);

            if let Some(parent) = slot.parent.take()
                && let Some(entry) = owners
                    .get_mut(parent.slot as usize)
                    .and_then(Option::as_mut)
                    .filter(|entry| entry.active && entry.generation == parent.generation)
            {
                let mut children = std::mem::take(&mut entry.children);
                let mut dead = entry.dead_children;

                forget_dead(&mut children, &mut dead, |child| {
                    owners[child.slot as usize]
                        .as_ref()
                        .is_some_and(|slot| slot.generation == child.generation)
                });

                if let Some(entry) = owners[parent.slot as usize].as_mut() {
                    entry.children = children;
                    entry.dead_children = dead;
                }
            }

            (context, scopes)
        };
    }

    fn dispose_node(&self, key: NodeKey) {
        if key.runtime != self.inner.identity {
            return;
        }

        let (_value, owner) = {
            let mut nodes = self.inner.nodes.borrow_mut();

            let Some(slot) = nodes
                .get_mut(key.slot as usize)
                .and_then(Option::as_mut)
                .filter(|slot| slot.generation == key.generation)
            else {
                return;
            };

            slot.observers.clear();
            slot.generation = slot.generation.saturating_add(1);

            if slot.generation != u32::MAX {
                self.inner.free_nodes.borrow_mut().push(key.slot);
            }

            (slot.value.take(), slot.owner)
        };

        // Absent while `owner` itself is being disposed.
        let _ = self.owner_slot_mut(owner, |owner| {
            let nodes = self.inner.nodes.borrow();

            forget_dead(&mut owner.nodes, &mut owner.dead_nodes, |node| {
                nodes[node.slot as usize]
                    .as_ref()
                    .is_some_and(|slot| slot.generation == node.generation)
            });
        });
    }

    fn insert_node<T: 'static>(&self, owner: OwnerKey, value: T) -> Option<NodeKey> {
        if !self.owner_alive(owner) {
            return None;
        }

        let key = {
            let mut nodes = self.inner.nodes.borrow_mut();
            let value: Box<dyn Any> = Box::new(value);

            let (slot, generation) = match self.inner.free_nodes.borrow_mut().pop() {
                Some(slot) => {
                    let entry = nodes[slot as usize]
                        .as_mut()
                        .expect("freed node slots stay allocated");

                    entry.owner = owner;
                    entry.type_id = TypeId::of::<T>();
                    entry.value = Some(value);

                    (slot, entry.generation)
                }
                None => {
                    let slot = nodes.len() as u32;

                    nodes.push(Some(NodeSlot {
                        generation: 0,
                        owner,
                        type_id: TypeId::of::<T>(),
                        value: Some(value),
                        observers: Vec::new(),
                    }));

                    (slot, 0)
                }
            };

            NodeKey {
                runtime: self.inner.identity,
                slot,
                generation,
            }
        };

        let _ = self.owner_slot_mut(owner, |owner| owner.nodes.push(key));

        Some(key)
    }

    fn node_alive(&self, key: NodeKey, type_id: TypeId) -> bool {
        key.runtime == self.inner.identity
            && self
                .inner
                .nodes
                .borrow()
                .get(key.slot as usize)
                .and_then(Option::as_ref)
                .is_some_and(|slot| {
                    slot.generation == key.generation
                        && slot.type_id == type_id
                        && slot.value.is_some()
                })
    }

    fn record(&self, key: NodeKey) {
        if let Some(dependencies) = self.inner.tracking.borrow_mut().last_mut()
            && !dependencies.contains(&key)
        {
            dependencies.push(key);
        }
    }

    fn read_node<T: 'static, R>(&self, key: NodeKey, read: impl FnOnce(&T) -> R) -> R {
        assert!(
            self.node_alive(key, TypeId::of::<T>()),
            "reactive value of type {} has been disposed or belongs to another runtime",
            std::any::type_name::<T>()
        );
        self.record(key);

        let nodes = self.inner.nodes.borrow();

        let value = nodes[key.slot as usize]
            .as_ref()
            .and_then(|slot| slot.value.as_ref())
            .expect("liveness was checked immediately before reading")
            .downcast_ref::<T>()
            .expect("generational reactive key type mismatch");

        read(value)
    }

    fn write_node<T: 'static, R>(
        &self,
        key: NodeKey,
        notify: bool,
        write: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        if !self.node_alive(key, TypeId::of::<T>()) {
            return None;
        }

        let result = {
            let mut nodes = self.inner.nodes.borrow_mut();
            let slot = nodes[key.slot as usize].as_mut()?;

            let value = slot
                .value
                .as_mut()
                .and_then(|value| value.downcast_mut::<T>())?;

            Some(write(value))
        }?;

        if notify {
            self.notify_node(key);
        }

        Some(result)
    }

    fn notify_node(&self, key: NodeKey) {
        let mut marked = false;

        {
            // Marking observers dirty changes no node, so the node's list is
            // read in place rather than copied on every write.
            let nodes = self.inner.nodes.borrow();

            let Some(slot) = nodes
                .get(key.slot as usize)
                .and_then(Option::as_ref)
                .filter(|slot| slot.generation == key.generation)
            else {
                return;
            };

            for &observer in &slot.observers {
                let valid = self
                    .inner
                    .observers
                    .borrow()
                    .get(&observer)
                    .is_some_and(|record| {
                        let valid = record.active.get()
                            && record.dependencies.borrow().contains(&key)
                            && self.owner_alive(record.owner);

                        if valid && !record.dirty.replace(true) {
                            self.inner.dirty.borrow_mut().insert(observer);
                        }

                        valid
                    });

                marked |= valid;
            }
        }

        if marked && self.inner.batch_depth.get() == 0 && !self.inner.flushing.get() {
            self.inner.hooks.schedule_flush();
        }
    }

    fn collect<R>(&self, run: impl FnOnce(&mut Cx) -> R, cx: &mut Cx) -> (R, Vec<NodeKey>) {
        self.inner.tracking.borrow_mut().push(Vec::new());
        let value = run(cx);
        let dependencies = self.inner.tracking.borrow_mut().pop().unwrap_or_default();

        (value, dependencies)
    }

    fn register_observer(
        &self,
        owner: OwnerKey,
        callback: ObserverCallback,
        dependencies: Vec<NodeKey>,
        dirty: bool,
    ) -> Option<u64> {
        if !self.owner_alive(owner) {
            return None;
        }

        let id = self.inner.next_observer.get();

        self.inner.next_observer.set(id.wrapping_add(1).max(1));
        let record = Rc::new(ObserverRecord {
            owner,
            callback,
            dependencies: RefCell::new(Vec::new()),
            active: Cell::new(true),
            dirty: Cell::new(dirty),
        });

        self.inner.observers.borrow_mut().insert(id, record.clone());
        self.replace_dependencies(id, &record, dependencies);
        let _ = self.owner_slot_mut(owner, |owner| owner.observers.push(id));

        if dirty {
            self.inner.dirty.borrow_mut().insert(id);
            self.inner.hooks.schedule_flush();
        }

        Some(id)
    }

    fn replace_dependencies(
        &self,
        observer: u64,
        record: &Rc<ObserverRecord>,
        mut dependencies: Vec<NodeKey>,
    ) {
        dependencies.dedup();
        dependencies.sort_unstable();
        dependencies.dedup();
        let old = std::mem::take(&mut *record.dependencies.borrow_mut());

        for key in old.iter().filter(|key| !dependencies.contains(key)) {
            if let Some(slot) = self
                .inner
                .nodes
                .borrow_mut()
                .get_mut(key.slot as usize)
                .and_then(Option::as_mut)
                .filter(|slot| slot.generation == key.generation)
            {
                slot.observers.retain(|candidate| *candidate != observer);
            }
        }

        for key in dependencies
            .iter()
            .filter(|key| !old.contains(key) && key.runtime == self.inner.identity)
        {
            if let Some(slot) = self
                .inner
                .nodes
                .borrow_mut()
                .get_mut(key.slot as usize)
                .and_then(Option::as_mut)
                .filter(|slot| slot.generation == key.generation)
                && !slot.observers.contains(&observer)
            {
                slot.observers.push(observer);
            }
        }

        *record.dependencies.borrow_mut() = dependencies;
    }

    fn remove_observer(&self, id: u64) {
        let Some(record) = self.inner.observers.borrow_mut().remove(&id) else {
            return;
        };

        record.active.set(false);
        record.dirty.set(false);
        self.inner.dirty.borrow_mut().remove(&id);

        for key in record.dependencies.borrow().iter() {
            if let Some(slot) = self
                .inner
                .nodes
                .borrow_mut()
                .get_mut(key.slot as usize)
                .and_then(Option::as_mut)
                .filter(|slot| slot.generation == key.generation)
            {
                slot.observers.retain(|candidate| *candidate != id);
            }
        }
    }

    fn spawn_task(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        self.inner.hooks.spawn_local(future)
    }
}

/// Signal reads being collected for one subscriber; see [`Cx::track`].
///
/// Dropping it without calling [`Tracking::subscribe`] discards the reads.
#[must_use = "dropping the tracking discards the collected reads"]
pub struct Tracking {
    cx: Cx,
    open: bool,
}

impl Tracking {
    /// Subscribes `on_change` to every signal and memo read since [`Cx::track`].
    ///
    /// `on_change` runs during the first flush after one of those values
    /// changes, then the subscription goes idle. Dropping the returned
    /// [`Subscription`] removes it. Returns `None` when nothing was read or the
    /// tracking owner is disposed.
    pub fn subscribe(mut self, on_change: impl FnOnce() + 'static) -> Option<Subscription> {
        self.open = false;

        let runtime = self.cx.runtime.clone();

        let dependencies = runtime
            .inner
            .tracking
            .borrow_mut()
            .pop()
            .unwrap_or_default();

        if dependencies.is_empty() {
            return None;
        }

        let mut on_change = Some(on_change);

        let callback: ObserverCallback = Rc::new(RefCell::new(move |_: &mut Runtime| {
            if let Some(on_change) = on_change.take() {
                on_change();
            }

            Vec::new()
        }));

        let owner = self.cx.owner.key;
        let id = runtime.register_observer(owner, callback, dependencies, false)?;

        Some(Subscription { runtime, owner, id })
    }
}

impl Drop for Tracking {
    fn drop(&mut self) {
        if self.open {
            self.cx.runtime.inner.tracking.borrow_mut().pop();
        }
    }
}

/// A one-shot change notification registered by [`Tracking::subscribe`].
pub struct Subscription {
    runtime: Runtime,
    owner: OwnerKey,
    id: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.runtime.remove_observer(self.id);

        let id = self.id;

        let _ = self.runtime.owner_slot_mut(self.owner, move |owner| {
            owner.observers.retain(|candidate| *candidate != id);
        });
    }
}

/// Stable identity of an owner within one reactive runtime.
///
/// The id compares equal only for the same generational slot in the same
/// runtime. A disposed owner's id is never reused: recreation produces a new
/// generation and therefore a different id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OwnerId(OwnerKey);

impl OwnerId {
    /// Whether the owner is still alive in `cx`'s runtime.
    pub fn is_alive(self, cx: &Cx) -> bool {
        cx.runtime.owner_alive(self.0)
    }
}

/// A copyable owner handle in one reactive runtime.
#[derive(PartialEq, Eq, Hash)]
pub struct Owner {
    key: OwnerKey,
    not_send: PhantomData<Rc<()>>,
}

impl Copy for Owner {}

impl Clone for Owner {
    fn clone(&self) -> Self {
        *self
    }
}

impl Owner {
    /// Returns this owner's stable identity within its runtime.
    pub fn id(self) -> OwnerId {
        OwnerId(self.key)
    }

    /// Whether this owner has not been disposed in `cx`'s runtime.
    pub fn is_alive(self, cx: &Cx) -> bool {
        cx.runtime.owner_alive(self.key)
    }

    /// Disposes this owner and its descendants.
    pub fn dispose(self, cx: &Cx) {
        cx.runtime.dispose_owner(self);
    }
}

/// Owner-scoped reactive operations.
pub struct Cx {
    runtime: Runtime,
    owner: Owner,
}

impl Clone for Cx {
    fn clone(&self) -> Self {
        Self {
            runtime: self.runtime.clone(),
            owner: self.owner,
        }
    }
}

impl Cx {
    /// Creates a context from explicit parts.
    pub fn new(runtime: Runtime, owner: Owner) -> Self {
        Self { runtime, owner }
    }

    /// Returns the runtime backing this context.
    pub fn runtime(&self) -> Runtime {
        self.runtime.clone()
    }

    /// Returns this context's owner.
    pub fn owner(&self) -> Owner {
        self.owner
    }

    /// Creates a child owner context.
    pub fn child(&self) -> Self {
        Self {
            runtime: self.runtime.clone(),
            owner: self.runtime.create_owner(self.owner.key),
        }
    }

    /// Starts collecting the signals and memos read from this point on.
    ///
    /// Unlike [`Cx::effect`], the reads happen inline in the caller's own code,
    /// which suits render functions: track, build, then
    /// [`Tracking::subscribe`] to learn when the result is out of date.
    /// Trackings nest and must finish in reverse order of creation.
    pub fn track(&self) -> Tracking {
        self.runtime.inner.tracking.borrow_mut().push(Vec::new());

        Tracking {
            cx: self.clone(),
            open: true,
        }
    }

    /// Runs `run` without tracking the signals and memos it reads.
    ///
    /// A retained backend builds rows and branches from inside an effect; the
    /// reads made while building them are not dependencies of that effect.
    pub fn untracked<R>(&self, run: impl FnOnce() -> R) -> R {
        struct Restore<'a> {
            inner: &'a RuntimeInner,
            outer: Vec<Vec<NodeKey>>,
        }

        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                *self.inner.tracking.borrow_mut() = std::mem::take(&mut self.outer);
            }
        }

        let outer = std::mem::take(&mut *self.runtime.inner.tracking.borrow_mut());

        let _restore = Restore {
            inner: &self.runtime.inner,
            outer,
        };

        run()
    }

    /// Whether signal reads are currently being collected for a subscriber.
    pub fn is_tracking(&self) -> bool {
        !self.runtime.inner.tracking.borrow().is_empty()
    }

    /// Serial of the construction pass most recently begun under this owner.
    ///
    /// `portable::Setup::new` begins a pass; backends compare this value
    /// across constructions to reset per-pass reactive-node identity. `0`
    /// means no pass has run under this owner.
    pub fn pass_serial(&self) -> u64 {
        self.runtime
            .owner_slot_mut(self.owner.key, |slot| slot.scope_pass)
            .unwrap_or(0)
    }

    /// Begins a construction pass under this owner.
    ///
    /// `portable::Setup::new` calls this once per setup scope. The serial lets
    /// backends reset per-pass node identity and lets [`Cx::end_pass`] dispose
    /// scoped children a pass did not use.
    pub fn begin_pass(&self) {
        let _ = self.owner_slot_write(|slot| {
            slot.scope_pass = slot.scope_pass.wrapping_add(1);
        });
    }

    /// Ends the current construction pass, disposing every scoped child whose
    /// key was not seen during the pass.
    ///
    /// Returns the owners disposed by this call. `portable::Setup` calls this
    /// on drop; it is a no-op when no pass is open or the owner is disposed.
    pub fn end_pass(&self) -> Vec<Owner> {
        let Some(serial) = self
            .runtime
            .owner_slot_mut(self.owner.key, |slot| slot.scope_pass)
        else {
            return Vec::new();
        };

        if serial == 0 {
            return Vec::new();
        }

        let stale = self
            .runtime
            .owner_slot_mut(self.owner.key, |slot| {
                slot.scopes
                    .iter()
                    .filter(|(_, entry)| entry.last_seen != serial)
                    .map(|(_, entry)| entry.owner)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let mut disposed = Vec::with_capacity(stale.len());

        for key in stale {
            let _ = self.owner_slot_write(move |slot| {
                slot.scopes.retain(|_, entry| entry.owner != key);
            });

            let owner = Owner {
                key,
                not_send: PhantomData,
            };

            self.runtime.dispose_owner(owner);
            disposed.push(owner);
        }

        disposed
    }

    /// Returns the context of the scoped child owner registered for `key`.
    ///
    /// The first call creates a child owner; later calls — in this pass or
    /// later ones — reuse it, keeping the scoped subtree's signals, effects,
    /// and backend node state alive across rebuilds. [`Cx::end_pass`] disposes
    /// scoped owners whose keys go unseen during a pass.
    ///
    /// # Panics
    /// Panics when this context's owner has been disposed.
    pub fn scope_child<K>(&self, key: K) -> Cx
    where
        K: Eq + Hash + 'static,
    {
        assert!(
            self.runtime.owner_alive(self.owner.key),
            "cannot create a scoped owner on a disposed owner"
        );

        let scoped = ScopeKey::new(key);

        let existing = self
            .runtime
            .owner_slot_mut(self.owner.key, |slot| {
                let serial = slot.scope_pass;

                slot.scopes.get_mut(&scoped).map(|entry| {
                    entry.last_seen = serial;

                    entry.owner
                })
            })
            .flatten();

        // A disposed scope stays in the table until the parent's next pass;
        // asking for it again starts a fresh one.
        if let Some(child) = existing.filter(|child| self.runtime.owner_alive(*child)) {
            return Cx {
                runtime: self.runtime.clone(),
                owner: Owner {
                    key: child,
                    not_send: PhantomData,
                },
            };
        }

        let child = self.child();
        let child_key = child.owner.key;

        let _ = self.owner_slot_write(move |slot| {
            slot.scopes.insert(
                scoped,
                ScopeEntry {
                    owner: child_key,
                    last_seen: slot.scope_pass,
                },
            );
        });

        child
    }

    /// Creates a signal disposed with this owner.
    pub fn signal<T: 'static>(&mut self, value: T) -> Signal<T> {
        let key = self
            .runtime
            .insert_node(self.owner.key, value)
            .expect("cannot create a signal on a disposed owner");

        Signal {
            key,
            value: PhantomData,
            not_send: PhantomData,
        }
    }

    /// Creates an equality-checked derived value.
    pub fn memo<T, F>(&mut self, compute: F) -> Memo<T>
    where
        T: PartialEq + 'static,
        F: FnMut(&mut Cx) -> T + 'static,
    {
        self.memo_impl(compute, true)
    }

    /// Creates a derived value whose observers are notified even when equal.
    pub fn memo_unchecked<T, F>(&mut self, compute: F) -> Memo<T>
    where
        T: PartialEq + 'static,
        F: FnMut(&mut Cx) -> T + 'static,
    {
        self.memo_impl(compute, false)
    }

    fn memo_impl<T, F>(&mut self, mut compute: F, suppress_equal: bool) -> Memo<T>
    where
        T: PartialEq + 'static,
        F: FnMut(&mut Cx) -> T + 'static,
    {
        let mut cx = self.clone();
        let (initial, dependencies) = self.runtime.collect(|cx| compute(cx), &mut cx);
        let output = self.signal(initial);
        let owner = self.owner;

        // Observers are stored in the runtime, so they take it as an argument
        // rather than capturing a context, which would keep it alive.
        let callback = Rc::new(RefCell::new(move |runtime: &mut Runtime| {
            let observer_cx = Cx::new(runtime.clone(), owner);

            let (value, dependencies) = runtime.collect(|cx| compute(cx), &mut observer_cx.clone());

            let _ = output.update_internal(&observer_cx, value, suppress_equal);

            dependencies
        }));

        self.runtime
            .register_observer(owner.key, callback, dependencies, false);

        Memo { signal: output }
    }

    /// Registers an effect. Its first run is queued for the backend flush.
    pub fn effect<F>(&mut self, mut callback: F)
    where
        F: FnMut(&mut Cx) + 'static,
    {
        let owner = self.owner;
        let cleanups = Rc::new(RefCell::new(Vec::<Box<dyn FnOnce()>>::new()));
        let effect_cleanups = Rc::clone(&cleanups);

        let callback = Rc::new(RefCell::new(move |runtime: &mut Runtime| {
            for cleanup in cleanups.borrow_mut().drain(..).rev() {
                cleanup();
            }

            runtime
                .inner
                .cleanups
                .borrow_mut()
                .push((owner.key, Vec::new()));
            let ((), dependencies) =
                runtime.collect(|cx| callback(cx), &mut Cx::new(runtime.clone(), owner));

            let registered = runtime
                .inner
                .cleanups
                .borrow_mut()
                .pop()
                .map(|(_, registered)| registered)
                .unwrap_or_default();

            *cleanups.borrow_mut() = registered;

            dependencies
        }));

        let _ = self
            .runtime
            .register_observer(owner.key, callback, Vec::new(), true);

        // Disposal runs whatever cleanups the latest effect run registered,
        // exactly once; re-runs drain the same slot before re-executing.
        // Registered on the owner directly: `on_cleanup` would hand it to an
        // enclosing effect when this one is created inside another's run.
        let _ = self.owner_slot_write(move |owner| {
            owner.cleanups.push(Box::new(move || {
                for cleanup in effect_cleanups.borrow_mut().drain(..).rev() {
                    cleanup();
                }
            }));
        });
    }

    /// Starts an owner-scoped resource and refetches when its synchronous inputs change.
    pub fn resource<T, E, F, Fut>(&mut self, mut factory: F) -> Resource<T, E>
    where
        T: 'static,
        E: Error + 'static,
        F: FnMut(&mut Cx) -> Fut + 'static,
        Fut: Future<Output = Result<T, E>> + 'static,
    {
        let state = self.signal(ResourceState::new());
        let retry = self.signal(0_u64);
        let owner = self.owner;

        let run = Rc::new(RefCell::new(move |runtime: &mut Runtime| {
            let ((), dependencies) = runtime.collect(
                |cx| {
                    retry.get(cx);
                    let future = factory(cx);

                    start_resource(cx, state, future);
                },
                &mut Cx::new(runtime.clone(), owner),
            );

            dependencies
        }));

        let dependencies = (run.borrow_mut())(&mut self.runtime.clone());

        self.runtime
            .register_observer(owner.key, run, dependencies, false);

        Resource { state, retry }
    }

    /// Provides typed scoped context to descendant owners.
    pub fn provide<T: Clone + 'static>(&mut self, value: T) {
        let _ = self.owner_slot_write(|owner| {
            owner.provide(TypeId::of::<T>(), Rc::new(value));
        });
    }

    fn owner_slot_write(&self, write: impl FnOnce(&mut OwnerSlot) + 'static) -> Option<()> {
        self.runtime.owner_slot_mut(self.owner.key, write)
    }

    /// Looks up the closest typed value in this owner ancestry.
    pub fn context<T: Clone + 'static>(&self) -> Option<T> {
        let mut owner = Some(self.owner.key);
        let owners = self.runtime.inner.owners.borrow();

        while let Some(key) = owner {
            let slot = owners
                .get(key.slot as usize)
                .and_then(Option::as_ref)
                .filter(|slot| slot.generation == key.generation)?;

            if let Some(value) = slot.context::<T>() {
                return value.downcast_ref::<T>().cloned();
            }

            if Some(key) == slot.parent {
                break;
            }

            owner = slot.parent;
        }

        None
    }

    /// Looks up a typed value provided on exactly this owner.
    ///
    /// Unlike [`Cx::context`], which walks the owner ancestry and returns the
    /// closest match, this checks only this owner's own slot. Portable
    /// component instances use it so a nested component of the same type
    /// cannot observe an ancestor's instance before providing its own.
    pub fn owner_context<T: Clone + 'static>(&self) -> Option<T> {
        let owners = self.runtime.inner.owners.borrow();

        let slot = owners
            .get(self.owner.key.slot as usize)
            .and_then(Option::as_ref)
            .filter(|slot| slot.generation == self.owner.key.generation)?;

        slot.context::<T>()
            .and_then(|value| value.downcast_ref::<T>().cloned())
    }

    /// Runs cleanup when this owner is disposed, or before the running effect's
    /// next execution when called inside that effect.
    ///
    /// "That effect" is one registered on this same owner: a context for
    /// another owner, such as a child built inside an effect, keeps its
    /// cleanups with its own owner.
    pub fn on_cleanup(&mut self, cleanup: impl FnOnce() + 'static) {
        if let Some((owner, effect)) = self.runtime.inner.cleanups.borrow_mut().last_mut()
            && *owner == self.owner.key
        {
            effect.push(Box::new(cleanup));

            return;
        }

        let _ = self.owner_slot_write(|owner| owner.cleanups.push(Box::new(cleanup)));
    }

    /// Spawns local asynchronous work owned by this owner.
    pub fn spawn(&mut self, future: impl Future<Output = ()> + 'static) {
        let token = self.runtime.spawn_task(Box::pin(future));

        let _ = self.owner_slot_write(|owner| owner.tasks.push(token));
    }
}

fn start_resource<T, E, Fut>(cx: &mut Cx, state: Signal<ResourceState<T, E>>, future: Fut)
where
    T: 'static,
    E: Error + 'static,
    Fut: Future<Output = Result<T, E>> + 'static,
{
    let Some(generation) = state.update(cx, |state| state.begin()) else {
        return;
    };

    let runtime = cx.runtime();
    // The task's token is stored in the runtime, so the task must not own it.
    let completion_runtime = runtime.downgrade();

    let token = runtime.spawn_task(Box::pin(async move {
        let result = future.await;

        if let Some(runtime) = completion_runtime.upgrade() {
            complete_resource(&runtime.root_cx(), state, generation, result);
        }
    }));

    let cx = Cx {
        runtime: runtime.clone(),
        owner: runtime.root_owner(),
    };

    let _ = state.update(&cx, |state| state.task = Some(token));
}

fn complete_resource<T, E>(
    cx: &Cx,
    state: Signal<ResourceState<T, E>>,
    generation: u64,
    result: Result<T, E>,
) where
    T: 'static,
    E: Error + 'static,
{
    let _ = state.update(cx, |state| state.complete(generation, result));
}

/// Generic dependency-set reconciliation shared by backend adapters.
///
/// Backends that keep renderer-native subscriptions can use this small owner
/// to compute additions and removals while retaining their renderer-specific
/// subscription objects.
#[derive(Debug)]
pub struct DependencyReconciler<K> {
    revision: u64,
    entries: HashMap<K, u64>,
}

impl<K> Default for DependencyReconciler<K> {
    fn default() -> Self {
        Self {
            revision: 0,
            entries: HashMap::new(),
        }
    }
}

/// The result of replacing one dependency set.
#[derive(Debug, Default)]
pub struct DependencyDiff<K> {
    /// Dependencies not present in the previous set.
    pub added: Vec<K>,
    /// Dependencies no longer present.
    pub removed: Vec<K>,
}

impl<K: Clone + Eq + Hash> DependencyReconciler<K> {
    /// Replaces the current set and reports its additions and removals.
    pub fn replace(&mut self, dependencies: impl IntoIterator<Item = K>) -> DependencyDiff<K> {
        self.revision = self.revision.wrapping_add(1);
        let mut added = Vec::new();

        for dependency in dependencies {
            match self.entries.entry(dependency) {
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    *entry.get_mut() = self.revision;
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    added.push(entry.key().clone());
                    entry.insert(self.revision);
                }
            }
        }

        let mut removed = Vec::new();
        let revision = self.revision;

        self.entries.retain(|key, entry_revision| {
            let keep = *entry_revision == revision;

            if !keep {
                removed.push(key.clone());
            }

            keep
        });

        DependencyDiff { added, removed }
    }
}

/// A renderer-independent dependency collection stack.
///
/// Backend adapters keep this owner in their application state. Dependency
/// values remain backend-defined; the tracker supplies nesting, panic-safe
/// scope pop, and pass-through of the adapter's reusable dependency buffer.
pub struct DependencyTracker<D> {
    stack: Rc<RefCell<Vec<Vec<D>>>>,
}

impl<D> Clone for DependencyTracker<D> {
    fn clone(&self) -> Self {
        Self {
            stack: Rc::clone(&self.stack),
        }
    }
}

impl<D> Default for DependencyTracker<D> {
    fn default() -> Self {
        Self {
            stack: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

struct DependencyTrackingScope<D>(DependencyTracker<D>);

impl<D> Drop for DependencyTrackingScope<D> {
    fn drop(&mut self) {
        self.0.stack.borrow_mut().pop();
    }
}

impl<D> DependencyTracker<D> {
    /// Runs `read` in a fresh collection scope.
    pub fn collect<R>(&self, read: impl FnOnce() -> R) -> (R, Vec<D>) {
        let mut dependencies = Vec::new();
        let value = self.collect_into(&mut dependencies, read);

        (value, dependencies)
    }

    /// Runs `read`, reusing the supplied vector as the collection buffer.
    pub fn collect_into<R>(&self, dependencies: &mut Vec<D>, read: impl FnOnce() -> R) -> R {
        self.stack.borrow_mut().push(std::mem::take(dependencies));
        let scope = DependencyTrackingScope(self.clone());
        let value = read();

        *dependencies = std::mem::take(scope.0.stack.borrow_mut().last_mut().unwrap());

        value
    }

    /// Records one backend-defined dependency in the innermost active scope.
    /// Reads outside a tracked computation are ignored.
    pub fn record(&self, dependency: D) {
        if let Some(dependencies) = self.stack.borrow_mut().last_mut() {
            dependencies.push(dependency);
        }
    }
}

/// Reconciles backend-native subscription ownership for changing dependencies.
///
/// `K` identifies a dependency, while `S` is the backend subscription token.
/// The reconciler owns only subscription tokens for currently active keys. New
/// subscriptions are installed before stale tokens are dropped, matching the
/// replacement ordering required by renderer observers.
pub struct SubscriptionReconciler<K, S> {
    revision: u64,
    entries: HashMap<K, SubscriptionSlot<S>>,
}

struct SubscriptionSlot<S> {
    revision: u64,
    _subscription: S,
}

impl<K, S> Default for SubscriptionReconciler<K, S> {
    fn default() -> Self {
        Self {
            revision: 0,
            entries: HashMap::new(),
        }
    }
}

impl<K: Clone + Eq + Hash, S> SubscriptionReconciler<K, S> {
    /// Replaces the dependency set, subscribing only additions and dropping removals.
    pub fn replace<A>(
        &mut self,
        dependencies: impl IntoIterator<Item = (K, A)>,
        mut subscribe: impl FnMut(&K, &A) -> Option<S>,
    ) {
        self.revision = self.revision.wrapping_add(1);

        for (key, data) in dependencies {
            match self.entries.entry(key) {
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    entry.get_mut().revision = self.revision;
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    if let Some(subscription) = subscribe(entry.key(), &data) {
                        entry.insert(SubscriptionSlot {
                            revision: self.revision,
                            _subscription: subscription,
                        });
                    }
                }
            }
        }

        let revision = self.revision;

        self.entries.retain(|_, slot| slot.revision == revision);
    }

    /// Whether no subscription-owning dependency is active.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of active subscription-owning dependencies.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Hierarchical typed context storage shared by backend adapters.
///
/// Keys are backend-defined component or owner identities. Lookup walks from
/// the starting key through installed parents and stops if a cycle reaches its
/// own parent, matching mount-time provider-chain semantics.
pub struct ScopedContext<K> {
    entries: HashMap<K, ScopedContextEntry<K>>,
}

struct ScopedContextEntry<K> {
    parent: K,
    values: HashMap<TypeId, Rc<dyn Any>>,
}

impl<K> Default for ScopedContext<K> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

impl<K: Copy + Eq + Hash> ScopedContext<K> {
    /// Installs or replaces a scope and its parent link.
    pub fn install(&mut self, key: K, parent: K) {
        self.entries.insert(
            key,
            ScopedContextEntry {
                parent,
                values: HashMap::new(),
            },
        );
    }

    /// Removes a scope and all values it provided.
    pub fn remove(&mut self, key: K) {
        self.entries.remove(&key);
    }

    /// Provides one typed value in a scope.
    pub fn provide<T: 'static>(&mut self, key: K, value: T) {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.values.insert(TypeId::of::<T>(), Rc::new(value));
        }
    }

    /// Looks up the closest typed value along the parent chain.
    pub fn context<T: Clone + 'static>(&self, start: K) -> Option<T> {
        let mut key = start;

        while let Some(entry) = self.entries.get(&key) {
            if let Some(value) = entry.values.get(&TypeId::of::<T>()) {
                return value.downcast_ref::<T>().cloned();
            }

            if key == entry.parent {
                break;
            }

            key = entry.parent;
        }

        None
    }
}

/// Owner-scoped resource lists and backend-independent disposal ordering.
///
/// Backends keep their concrete cleanup, task, retained-object, and signal
/// registration types. `dispose_with` enforces the shared ordering: cancel
/// tasks first, run cleanups in reverse registration order, release retained
/// objects, then dispose owned signals.
pub struct OwnerResources<C, T, R, S> {
    cleanups: Vec<C>,
    tasks: Vec<T>,
    retained: Vec<R>,
    signals: Vec<S>,
}

impl<C, T, R, S> Default for OwnerResources<C, T, R, S> {
    fn default() -> Self {
        Self {
            cleanups: Vec::new(),
            tasks: Vec::new(),
            retained: Vec::new(),
            signals: Vec::new(),
        }
    }
}

impl<C, T, R, S> OwnerResources<C, T, R, S> {
    /// Registers an unmount cleanup.
    pub fn push_cleanup(&mut self, cleanup: C) {
        self.cleanups.push(cleanup);
    }

    /// Registers a cancel-on-drop task token.
    pub fn push_task(&mut self, task: T) {
        self.tasks.push(task);
    }

    /// Registers a retained backend object.
    pub fn push_retained(&mut self, retained: R) {
        self.retained.push(retained);
    }

    /// Registers an owned signal disposal record.
    pub fn push_signal(&mut self, signal: S) {
        self.signals.push(signal);
    }

    /// Disposes resources in the shared owner order.
    pub fn dispose_with<A>(&mut self, context: &mut A, mut dispose_signal: impl FnMut(S, &mut A))
    where
        C: FnOnce(&mut A),
    {
        self.tasks.clear();

        for cleanup in self.cleanups.drain(..).rev() {
            cleanup(context);
        }

        self.retained.clear();

        for signal in self.signals.drain(..) {
            dispose_signal(signal, context);
        }
    }
}

/// A copyable generational signal handle.
pub struct Signal<T: 'static> {
    key: NodeKey,
    value: PhantomData<fn() -> T>,
    not_send: PhantomData<Rc<()>>,
}

impl<T> Copy for Signal<T> {}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> PartialEq for Signal<T> {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl<T> Eq for Signal<T> {}

impl<T: 'static> Signal<T> {
    /// Clones the current value and records the read in the active computation.
    ///
    /// # Panics
    /// Panics when the handle is disposed or belongs to another runtime.
    pub fn get(self, cx: &Cx) -> T
    where
        T: Clone,
    {
        self.with(cx, Clone::clone)
    }

    /// Reads the current value without cloning it.
    ///
    /// # Panics
    /// Panics when the handle is disposed or belongs to another runtime.
    pub fn with<R>(self, cx: &Cx, read: impl FnOnce(&T) -> R) -> R {
        cx.runtime.read_node(self.key, read)
    }

    /// Replaces the value and notifies affected observers. Disposed handles are inert.
    pub fn set(self, cx: &Cx, value: T) {
        self.update(cx, |current| *current = value);
    }

    /// Replaces the value only when it differs. Disposed handles are inert.
    pub fn set_if_changed(self, cx: &Cx, value: T)
    where
        T: PartialEq,
    {
        let changed = cx.runtime.write_node(self.key, false, |current| {
            if *current == value {
                false
            } else {
                *current = value;

                true
            }
        });

        if changed == Some(true) {
            cx.runtime.notify_node(self.key);
        }
    }

    /// Mutates the value and notifies affected observers, returning `None` after disposal.
    pub fn update<R>(self, cx: &Cx, update: impl FnOnce(&mut T) -> R) -> Option<R> {
        cx.runtime.write_node(self.key, true, update)
    }

    fn update_internal(self, cx: &Cx, value: T, suppress_equal: bool) -> Option<bool>
    where
        T: PartialEq,
    {
        cx.runtime
            .write_node(self.key, false, |current| {
                if suppress_equal && *current == value {
                    false
                } else {
                    *current = value;

                    true
                }
            })
            .inspect(|changed| {
                if *changed {
                    cx.runtime.notify_node(self.key);
                }
            })
    }

    /// Disposes this value independent of its owner. Later writes are inert.
    pub fn dispose(self, cx: &Cx) {
        cx.runtime.dispose_node(self.key);
    }

    /// Whether the handle still resolves in this runtime.
    pub fn is_alive(self, cx: &Cx) -> bool {
        cx.runtime.node_alive(self.key, TypeId::of::<T>())
    }
}

/// A copyable read-only derived signal.
pub struct Memo<T: 'static> {
    signal: Signal<T>,
}

impl<T> Copy for Memo<T> {}

impl<T> Clone for Memo<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> Memo<T> {
    /// Clones the current derived value.
    pub fn get(self, cx: &Cx) -> T
    where
        T: Clone,
    {
        self.signal.get(cx)
    }

    /// Reads the current derived value without cloning it.
    pub fn with<R>(self, cx: &Cx, read: impl FnOnce(&T) -> R) -> R {
        self.signal.with(cx, read)
    }

    /// Whether the memo storage is still alive.
    pub fn is_alive(self, cx: &Cx) -> bool {
        self.signal.is_alive(cx)
    }
}

/// Loading state for a neutral resource.
#[derive(Debug)]
pub enum ResourceStatus<T, E> {
    /// A generation is in flight.
    Loading(u64),
    /// The latest generation completed successfully.
    Ready(T),
    /// The latest completed generation failed.
    Failed(E),
}

/// Internal resource state stored in a signal.
pub struct ResourceState<T, E> {
    status: Option<ResourceStatus<T, E>>,
    latest: Option<T>,
    generation: u64,
    task: Option<Box<dyn TaskCancellation>>,
}

impl<T, E> ResourceState<T, E> {
    fn new() -> Self {
        Self {
            status: None,
            latest: None,
            generation: 0,
            task: None,
        }
    }

    fn begin(&mut self) -> u64 {
        self.task.take();
        self.generation = self.generation.wrapping_add(1);

        if let Some(ResourceStatus::Ready(value)) = self.status.take() {
            self.latest = Some(value);
        }

        self.status = Some(ResourceStatus::Loading(self.generation));

        self.generation
    }

    fn complete(&mut self, generation: u64, result: Result<T, E>) -> bool
    where
        E: Error,
    {
        if generation != self.generation {
            return false;
        }

        match result {
            Ok(value) => {
                self.latest = None;
                self.status = Some(ResourceStatus::Ready(value));
            }
            Err(error) => self.status = Some(ResourceStatus::Failed(error)),
        }

        self.task.take();

        true
    }
}

/// A copyable owner-scoped asynchronous resource handle.
pub struct Resource<T: 'static, E: Error + 'static> {
    state: Signal<ResourceState<T, E>>,
    retry: Signal<u64>,
}

impl<T, E: Error> Copy for Resource<T, E> {}

impl<T, E: Error> Clone for Resource<T, E> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static, E: Error + 'static> Resource<T, E> {
    /// Reads the current status.
    pub fn with_status<R>(
        self,
        cx: &Cx,
        read: impl FnOnce(Option<&ResourceStatus<T, E>>) -> R,
    ) -> R {
        self.state.with(cx, |state| read(state.status.as_ref()))
    }

    /// Reads the latest successful value, retained while a replacement loads or fails.
    pub fn with_latest<R>(self, cx: &Cx, read: impl FnOnce(Option<&T>) -> R) -> R {
        self.state.with(cx, |state| {
            read(match &state.status {
                Some(ResourceStatus::Ready(value)) => Some(value),
                _ => state.latest.as_ref(),
            })
        })
    }

    /// Whether a generation is currently in flight.
    pub fn is_loading(self, cx: &Cx) -> bool {
        self.with_status(cx, |status| {
            matches!(status, Some(ResourceStatus::Loading(_)))
        })
    }

    /// Requests another attempt. Disposed handles are inert.
    pub fn retry(self, cx: &Cx) {
        self.retry.update(cx, |retry| {
            *retry = retry.wrapping_add(1);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_reconciler_reports_replacement() {
        let mut reconciler = DependencyReconciler::default();
        let first = reconciler.replace([1, 2, 2]);
        let second = reconciler.replace([2, 3]);

        assert_eq!(first.added, [1, 2]);
        assert!(first.removed.is_empty());
        assert_eq!(second.added, [3]);
        assert_eq!(second.removed, [1]);
    }

    /// Physical node slots, owner slots, and the longest owner-side key list.
    fn storage(runtime: &Runtime) -> (usize, usize, usize) {
        let owners = runtime.inner.owners.borrow();

        let longest = owners
            .iter()
            .flatten()
            .map(|owner| owner.children.len().max(owner.nodes.len()))
            .max()
            .unwrap_or(0);

        (runtime.inner.nodes.borrow().len(), owners.len(), longest)
    }

    #[test]
    fn storage_stays_bounded_across_mount_and_dispose_cycles() {
        let runtime = Runtime::new();
        let root = runtime.root_cx();
        let dropped = Rc::new(Cell::new(0));
        let mut first = None;

        struct Probe(Rc<Cell<usize>>);

        impl Drop for Probe {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }

        for _ in 0..200 {
            let mut list = root.child();

            for row in 0..10 {
                let mut cx = list.scope_child(row);
                let value = cx.signal(row);
                let doubled = cx.memo(move |cx| value.get(cx) * 2);

                cx.provide(Rc::new(Probe(dropped.clone())));
                cx.effect(move |cx| {
                    doubled.get(cx);
                });
            }

            // Short-lived owners and signals under an owner that stays mounted.
            list.child().owner().dispose(&root);
            list.signal(0).dispose(&root);
            runtime.flush();
            list.owner().dispose(&root);

            let counts = storage(&runtime);

            assert_eq!(*first.get_or_insert(counts), counts);
        }

        assert_eq!(dropped.get(), 2000, "disposal releases provided context");

        for _ in 0..1000 {
            root.child().owner().dispose(&root);
            root.clone().signal(0).dispose(&root);
        }

        let (nodes, owners, longest) = storage(&runtime);

        assert!(
            nodes < 40 && owners < 20 && longest < 8,
            "{nodes} {owners} {longest}"
        );
        assert!(runtime.inner.observers.borrow().is_empty());
    }

    #[test]
    fn a_disposed_scope_is_replaced_by_a_live_one() {
        let runtime = Runtime::new();
        let root = runtime.root_cx();
        let first = root.scope_child("row");

        first.owner().dispose(&root);

        let second = root.scope_child("row");

        assert!(second.owner().is_alive(&root));
        assert!(root.scope_child("row").owner() == second.owner());
    }

    #[test]
    fn a_weak_runtime_does_not_keep_the_runtime_alive() {
        let runtime = Runtime::new();
        let weak = runtime.downgrade();

        assert!(weak.upgrade().is_some());

        drop(runtime);

        assert!(weak.upgrade().is_none());
    }

    /// Holds submitted futures outside the runtime, as an executor does.
    #[derive(Clone, Default)]
    struct QueuedHooks(Rc<RefCell<Vec<LocalBoxFuture>>>);

    impl BackendHooks for QueuedHooks {
        fn schedule_flush(&self) {}

        fn spawn_local(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
            self.0.borrow_mut().push(future);

            Box::new(())
        }
    }

    #[test]
    fn effects_memos_and_resources_do_not_keep_the_runtime_alive() {
        let hooks = QueuedHooks::default();
        let runtime = Runtime::with_hooks(hooks.clone());
        let weak = runtime.downgrade();
        let mut root = runtime.root_cx();
        let value = root.signal(1_u32);
        let doubled = root.memo(move |cx| value.get(cx) * 2);

        root.effect(move |cx| {
            let _ = doubled.get(cx);
        });

        let _resource = root.resource(move |cx| {
            let value = value.get(cx);

            async move { Ok::<_, std::fmt::Error>(value) }
        });

        runtime.flush();
        drop(root);
        drop(runtime);

        assert!(weak.upgrade().is_none());

        // The load finishes after the runtime is gone.
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());

        for mut future in hooks.0.take() {
            assert!(future.as_mut().poll(&mut cx).is_ready());
        }
    }

    #[test]
    fn a_cleanup_registered_on_another_owner_waits_for_that_owner() {
        let runtime = Runtime::new();
        let root = runtime.root_cx();
        let owner = root.child();
        let source = root.clone().signal(0_u32);
        let cleanups = Rc::new(Cell::new(0));
        let mut effects = root.child();

        effects.effect({
            let owner = owner.clone();
            let cleanups = Rc::clone(&cleanups);

            move |cx| {
                if source.get(cx) == 0 {
                    let cleanups = Rc::clone(&cleanups);

                    owner
                        .clone()
                        .on_cleanup(move || cleanups.set(cleanups.get() + 1));
                }
            }
        });
        runtime.flush();
        source.set(&root, 1);
        runtime.flush();

        assert_eq!(cleanups.get(), 0, "the effect run does not own it");

        owner.owner().dispose(&root);

        assert_eq!(cleanups.get(), 1);
    }

    #[test]
    fn an_effect_created_inside_an_effect_keeps_its_cleanups() {
        let runtime = Runtime::new();
        let root = runtime.root_cx();
        let outer = root.clone().signal(0_u32);
        let cleanups = Rc::new(Cell::new(0));
        let mut owner = root.child();

        owner.effect({
            let cleanups = Rc::clone(&cleanups);

            move |cx| {
                if outer.get(cx) == 0 {
                    let cleanups = Rc::clone(&cleanups);

                    cx.effect(move |cx| {
                        let cleanups = Rc::clone(&cleanups);

                        cx.on_cleanup(move || cleanups.set(cleanups.get() + 1));
                    });
                }
            }
        });
        runtime.flush();
        outer.set(&root, 1);
        runtime.flush();

        assert_eq!(cleanups.get(), 0, "the outer effect does not own them");

        owner.owner().dispose(&root);

        assert_eq!(cleanups.get(), 1);
    }

    #[test]
    fn untracked_reads_do_not_subscribe() {
        let runtime = Runtime::new();
        let mut root = runtime.root_cx();
        let tracked = root.signal(0_u32);
        let ignored = root.signal(0_u32);
        let runs = Rc::new(Cell::new(0));

        root.effect({
            let runs = Rc::clone(&runs);

            move |cx| {
                tracked.get(cx);
                let reader = cx.clone();

                cx.untracked(|| ignored.get(&reader));
                runs.set(runs.get() + 1);
            }
        });
        runtime.flush();
        ignored.set(&runtime.root_cx(), 1);
        runtime.flush();
        assert_eq!(runs.get(), 1);

        tracked.set(&runtime.root_cx(), 1);
        runtime.flush();
        assert_eq!(runs.get(), 2);
    }

    #[test]
    fn flushing_keeps_the_callers_tracking() {
        let runtime = Runtime::new();
        let mut root = runtime.root_cx();
        let before = root.signal(0_u32);
        let after = root.signal(0_u32);
        let effect_only = root.signal(0_u32);
        let changes = Rc::new(Cell::new(0));

        root.effect(move |cx| {
            effect_only.get(cx);
        });

        let subscribe = || {
            let tracking = root.track();

            before.get(&root);
            runtime.flush();
            after.get(&root);

            let changes = Rc::clone(&changes);

            tracking.subscribe(move || changes.set(changes.get() + 1))
        };

        for (written, expected) in [(before, 1), (after, 2), (effect_only, 2)] {
            let subscription = subscribe();

            written.update(&root, |value| *value += 1);
            runtime.flush();
            drop(subscription);

            assert_eq!(changes.get(), expected);
        }
    }

    #[test]
    fn stale_handles_never_reach_a_reused_slot() {
        let runtime = Runtime::new();
        let root = runtime.root_cx();
        let mut old = root.child();
        let stale = old.signal(1_u32);

        old.provide(1_u32);
        old.owner().dispose(&root);

        let mut new = root.child();
        let fresh = new.signal(2_u32);

        new.provide(2_u32);

        assert_eq!(stale.key.slot, fresh.key.slot, "node slot is reused");
        assert_eq!(
            old.owner.key.slot, new.owner.key.slot,
            "owner slot is reused"
        );
        assert!(stale != fresh);
        assert!(old.owner().id() != new.owner().id());
        assert!(!stale.is_alive(&root));
        assert!(!old.owner().is_alive(&root));
        assert!(!old.owner().id().is_alive(&root));
        assert_eq!(old.context::<u32>(), None);
        assert_eq!(old.owner_context::<u32>(), None);
        assert_eq!(old.pass_serial(), 0);

        stale.set(&root, 9);
        stale.set_if_changed(&root, 9);
        assert_eq!(stale.update(&root, |value| *value += 1), None);
        stale.dispose(&root);
        old.owner().dispose(&root);
        old.provide(9_u32);
        old.begin_pass();

        assert_eq!(fresh.get(&root), 2);
        assert_eq!(new.context::<u32>(), Some(2));
        assert_eq!(new.pass_serial(), 0);
        assert!(new.owner().is_alive(&root));

        let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stale.get(&root)));

        assert!(read.is_err(), "reads through a stale handle are diagnosed");
    }

    #[test]
    fn dropping_a_stale_dependency_keeps_the_reused_slot_subscribed() {
        let runtime = Runtime::new();
        let mut root = runtime.root_cx();
        let current = Rc::new(Cell::new(None::<Signal<u32>>));
        let seen = Rc::new(Cell::new(0));
        let swap = root.signal(true);

        current.set(Some(root.signal(1)));

        root.effect({
            let current = current.clone();
            let seen = seen.clone();

            move |cx| {
                let first = current.get().expect("set above");

                first.get(cx);

                if swap.get(cx) {
                    // Read, dispose, and replace within one run.
                    first.dispose(cx);
                    current.set(Some(cx.signal(2)));
                }

                seen.set(current.get().expect("set above").get(cx));
            }
        });

        runtime.flush();
        swap.set(&root, false);
        runtime.flush();

        let second = current.get().expect("set above");

        second.set(&root, 7);
        runtime.flush();

        assert_eq!(seen.get(), 7);
    }

    #[test]
    fn cleanups_still_see_context_while_the_subtree_is_disposed() {
        let runtime = Runtime::new();
        let root = runtime.root_cx();
        let mut parent = root.child();
        let mut child = parent.child();
        let seen = Rc::new(RefCell::new(Vec::new()));

        parent.provide(5_u32);

        for mut cx in [parent.clone(), child.clone()] {
            let probe = cx.clone();
            let seen = seen.clone();

            cx.on_cleanup(move || seen.borrow_mut().push(probe.context::<u32>()));
        }

        child.provide(6_u8);
        parent.owner().dispose(&root);

        assert_eq!(*seen.borrow(), [Some(5), Some(5)]);
    }
}
