//! Runtime half of the concrete `view!(zgx => ...)` keyed `for` lowering.

use rake_view_core::portable::KeyedItem;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;
use zgx::compose::{self, Context, View};

/// A `compose::keyed` list whose rows also follow their items.
///
/// A row with an unchanged key and an equal item keeps its node. A changed
/// item replaces the node with a newly built one, so state local to that node
/// is not carried over.
#[doc(hidden)]
pub fn keyed_view<K, T>(
    mut items: impl FnMut() -> Vec<(K, T)> + 'static,
    mut build: impl FnMut(K, T, &mut Context) -> View + 'static,
) -> View
where
    K: Eq + Hash + Clone + 'static,
    T: KeyedItem,
{
    let values: Rc<RefCell<HashMap<K, (T, u64)>>> = Rc::default();
    let written = values.clone();
    let mut generation = 0_u64;

    // `compose::keyed` keeps a node while its key is unchanged, so the key
    // carries a generation that advances when the item does.
    compose::keyed(
        move || {
            let fresh = items();
            let mut previous = written.borrow_mut();
            let mut next = HashMap::with_capacity(fresh.len());
            let mut keys = Vec::with_capacity(fresh.len());

            for (key, item) in fresh {
                let generation = match previous.get(&key) {
                    Some((old, generation)) if *old == item => *generation,
                    _ => {
                        generation += 1;
                        generation
                    }
                };

                keys.push((key.clone(), generation));

                assert!(
                    next.insert(key, (item, generation)).is_none(),
                    "duplicate key in a zgx keyed list"
                );
            }

            *previous = next;

            keys
        },
        move |(key, _), cx| {
            let item = values
                .borrow()
                .get(&key)
                .map(|(item, _)| item.clone())
                .expect("rake zgx keyed row value missing for a new key");

            build(key, item, cx)
        },
    )
}
