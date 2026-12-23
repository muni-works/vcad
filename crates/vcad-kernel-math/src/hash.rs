//! Hash tables that keep the same order in every run.
//!
//! The standard library seeds each table at random, so walking one visits
//! its entries in a different order every time. In the kernel that order
//! reaches the result: which triangle is written first, which of two equally
//! good edges is taken. These tables have a fixed seed instead. The same
//! operations on the same input then give the same solid and the same file.
//!
//! They are the standard tables apart from that. `new()` exists only for the
//! random seed, so make them with `default()`.

use std::collections::hash_map::DefaultHasher;
use std::hash::BuildHasherDefault;

/// [`std::collections::HashMap`] with a fixed seed.
pub type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<DefaultHasher>>;

/// [`std::collections::HashSet`] with a fixed seed.
pub type HashSet<T> = std::collections::HashSet<T, BuildHasherDefault<DefaultHasher>>;
