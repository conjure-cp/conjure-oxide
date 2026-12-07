//! Hash-based collections used throughout Conjure Oxide.
//!
//! These are the `std` and [`indexmap`] collections with
//! [rapidhash](https://github.com/hoxxep/rapidhash)'s fast, randomly seeded hasher
//! ([`RandomState`]) in place of SipHash. Use them instead of the `std::collections` and
//! `indexmap` types.
//!
//! Because the hasher is not the default one:
//!
//! - `new()` and `with_capacity()` come from [`HashMapExt`], [`HashSetExt`], [`IndexMapExt`] and
//!   [`IndexSetExt`], so import the matching trait alongside the type.
//! - `from([...])` only exists for the default hasher; use `from_iter([...])`.

pub use rapidhash::{HashMapExt, HashSetExt};

/// The hasher used by every collection in this module.
pub type RandomState = rapidhash::fast::RandomState;

/// A [`std::collections::HashMap`] using rapidhash.
pub type HashMap<K, V> = rapidhash::RapidHashMap<K, V>;

/// A [`std::collections::HashSet`] using rapidhash.
pub type HashSet<T> = rapidhash::RapidHashSet<T>;

/// An [`indexmap::IndexMap`] using rapidhash.
#[allow(clippy::disallowed_types)]
pub type IndexMap<K, V> = indexmap::IndexMap<K, V, RandomState>;

/// An [`indexmap::IndexSet`] using rapidhash.
#[allow(clippy::disallowed_types)]
pub type IndexSet<T> = indexmap::IndexSet<T, RandomState>;

/// `new()` and `with_capacity()` for [`IndexMap`], which `indexmap` only provides for its default
/// hasher.
pub trait IndexMapExt {
    fn new() -> Self;
    fn with_capacity(capacity: usize) -> Self;
}

impl<K, V> IndexMapExt for IndexMap<K, V> {
    fn new() -> Self {
        Self::default()
    }

    fn with_capacity(capacity: usize) -> Self {
        Self::with_capacity_and_hasher(capacity, RandomState::default())
    }
}

/// `new()` and `with_capacity()` for [`IndexSet`], which `indexmap` only provides for its default
/// hasher.
pub trait IndexSetExt {
    fn new() -> Self;
    fn with_capacity(capacity: usize) -> Self;
}

impl<T> IndexSetExt for IndexSet<T> {
    fn new() -> Self {
        Self::default()
    }

    fn with_capacity(capacity: usize) -> Self {
        Self::with_capacity_and_hasher(capacity, RandomState::default())
    }
}
