//! HashMap builtin: keys are integers or strings; values may be int, float, string, array, or map.

#![allow(dead_code)]

use boyia_plugin_sdk::{boyia_class, boyia_native_object};
use boyia_plugin_sdk::BoyiaScalar;
use std::collections::HashMap as StdHashMap;

#[boyia_native_object]
pub struct HashMapBuiltins {
    #[boyia_field(skip, init = "StdHashMap::new()")]
    entries: StdHashMap<BoyiaScalar, BoyiaScalar>,
}

#[boyia_class(name = "HashMap", registrar = builtin_hashmap_class)]
impl HashMapBuiltins {
    /// Insert or update `key` with `value`.
    #[boyia_builtin_method(method = "put")]
    fn put(&mut self, key: BoyiaScalar, value: BoyiaScalar) -> bool {
        self.entries.insert(key, value);
        true
    }

    /// Return the value for `key`; missing int keys default to `0`, string keys to `""`.
    #[boyia_builtin_method(method = "get")]
    fn get(&self, key: BoyiaScalar) -> BoyiaScalar {
        self.entries
            .get(&key)
            .cloned()
            .unwrap_or_else(|| BoyiaScalar::missing_default_for_key(&key))
    }

    /// Return the value for `key`, or `default` when missing.
    #[boyia_builtin_method(method = "getOr")]
    fn get_or(&self, key: BoyiaScalar, default: BoyiaScalar) -> BoyiaScalar {
        self.entries.get(&key).cloned().unwrap_or(default)
    }

    /// Remove `key`; returns true when the key existed.
    #[boyia_builtin_method(method = "remove")]
    fn remove(&mut self, key: BoyiaScalar) -> bool {
        self.entries.remove(&key).is_some()
    }

    /// Clear all entries.
    #[boyia_builtin_method(method = "clear")]
    fn clear(&mut self) -> bool {
        self.entries.clear();
        true
    }

    /// Return whether `key` exists.
    #[boyia_builtin_method(method = "has")]
    fn has(&self, key: BoyiaScalar) -> bool {
        self.entries.contains_key(&key)
    }

    /// Number of entries.
    #[boyia_builtin_method(method = "size")]
    fn size(&self) -> u64 {
        self.entries.len() as u64
    }

    /// All keys as a Boyia Array (each element is int or string; keys are never float).
    #[boyia_builtin_method(method = "keys")]
    fn keys(&self) -> Vec<BoyiaScalar> {
        self.entries.keys().cloned().collect()
    }

    /// All values as a Boyia Array (each element is int, float, string, array, or map).
    #[boyia_builtin_method(method = "values")]
    fn values(&self) -> Vec<BoyiaScalar> {
        self.entries.values().cloned().collect()
    }
}
