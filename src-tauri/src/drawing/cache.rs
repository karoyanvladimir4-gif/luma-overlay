//! Small weighted LRU cache used by the renderer's path cache, the text/font
//! caches and the icon raster cache. Budgets are expressed in bytes (plus an
//! optional entry count cap), so caches bound real memory instead of an
//! arbitrary number of items.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

#[derive(Debug)]
struct Entry<V> {
    value: V,
    weight: usize,
    stamp: u64,
}

/// LRU cache with a weight budget. `get` refreshes recency; inserts evict the
/// least-recently-used entries until both the byte budget and the entry cap
/// hold. A single item heavier than the whole budget is rejected.
pub struct WeightedLru<K, V> {
    map: HashMap<K, Entry<V>>,
    /// (key, stamp) ordered from oldest to newest. Stale entries (from updates
    /// or a previous touch) are skipped lazily during eviction/compaction.
    order: VecDeque<(K, u64)>,
    weight: usize,
    max_weight: usize,
    max_entries: usize,
    stamp: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl<K: Eq + Hash + Clone, V: Clone> WeightedLru<K, V> {
    pub fn new(max_weight: usize, max_entries: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            weight: 0,
            max_weight: max_weight.max(1),
            max_entries: max_entries.max(1),
            stamp: 1,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    fn next_stamp(&mut self) -> u64 {
        let s = self.stamp;
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            // Wrapping is practically unreachable (2^64 touches); reset stamps
            // deterministically to keep ordering valid if it ever happens.
            self.stamp = 1;
            let mut s = 1u64;
            for e in self.map.values_mut() {
                e.stamp = s;
                s += 1;
            }
            self.order.clear();
            for (k, e) in &self.map {
                self.order.push_back((k.clone(), e.stamp));
            }
            self.stamp = s;
        }
        s
    }

    /// Look up a value and mark it most-recently-used.
    pub fn get(&mut self, key: &K) -> Option<V> {
        let stamp = self.stamp;
        let Some(entry) = self.map.get_mut(key) else {
            self.misses += 1;
            return None;
        };
        entry.stamp = stamp;
        let value = entry.value.clone();
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            // Let the next call handle the reset.
            self.stamp = u64::MAX;
        }
        self.order.push_back((key.clone(), stamp));
        self.hits += 1;
        Some(value)
    }

    pub fn contains(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    pub fn insert(&mut self, key: K, value: V, weight: usize) {
        let weight = weight.max(1);
        if weight > self.max_weight {
            // Too large to ever fit: do not retain it (and drop any old value).
            if let Some(old) = self.map.remove(&key) {
                self.weight = self.weight.saturating_sub(old.weight);
            }
            return;
        }
        if let Some(old) = self.map.remove(&key) {
            self.weight = self.weight.saturating_sub(old.weight);
        }
        self.evict_until_fits(weight);
        let stamp = self.next_stamp();
        self.map.insert(
            key.clone(),
            Entry {
                value,
                weight,
                stamp,
            },
        );
        self.order.push_back((key, stamp));
        self.weight += weight;
    }

    fn evict_until_fits(&mut self, incoming: usize) {
        while self.map.len() >= self.max_entries
            || self.weight.saturating_add(incoming) > self.max_weight
        {
            let Some((key, stamp)) = self.order.pop_front() else {
                // Map may contain entries whose order entries were compacted;
                // fall back to removing the oldest by stamp.
                let oldest = self
                    .map
                    .iter()
                    .min_by_key(|(_, e)| e.stamp)
                    .map(|(k, _)| k.clone());
                let Some(oldest) = oldest else { break };
                if let Some(removed) = self.map.remove(&oldest) {
                    self.weight = self.weight.saturating_sub(removed.weight);
                    self.evictions += 1;
                }
                continue;
            };
            let is_current = self.map.get(&key).is_some_and(|entry| entry.stamp == stamp);
            if is_current {
                if let Some(removed) = self.map.remove(&key) {
                    self.weight = self.weight.saturating_sub(removed.weight);
                    self.evictions += 1;
                }
                break;
            }
        }
        self.compact_order();
    }

    fn compact_order(&mut self) {
        if self.order.len() > self.map.len().saturating_mul(2) + 32 {
            self.order
                .retain(|(k, stamp)| self.map.get(k).is_some_and(|entry| entry.stamp == *stamp));
        }
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.weight = 0;
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn weight(&self) -> usize {
        self.weight
    }

    pub fn max_weight(&self) -> usize {
        self.max_weight
    }

    pub fn set_budget(&mut self, max_weight: usize, max_entries: usize) {
        self.max_weight = max_weight.max(1);
        self.max_entries = max_entries.max(1);
        self.evict_until_fits(0);
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            entries: self.map.len(),
            bytes: self.weight,
            max_bytes: self.max_weight,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub entries: usize,
    pub bytes: usize,
    pub max_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_evicts_least_recently_used_by_bytes_and_entries() {
        let mut c: WeightedLru<u32, u32> = WeightedLru::new(100, 16);
        c.insert(1, 10, 40);
        c.insert(2, 20, 40);
        c.insert(3, 30, 40); // 120 > 100 → evicts 1
        assert_eq!(c.get(&1), None);
        assert_eq!(c.get(&2), Some(20));
        assert_eq!(c.get(&3), Some(30));
        assert_eq!(c.weight(), 80);
        // Touch 2 so 3 becomes the oldest, then insert another 40-byte item.
        assert_eq!(c.get(&2), Some(20));
        c.insert(4, 40, 40);
        assert_eq!(c.get(&3), None, "least recently used entry is evicted");
        assert_eq!(c.get(&2), Some(20));
        assert_eq!(c.get(&4), Some(40));
        // Entry cap enforcement.
        let mut small: WeightedLru<u32, u32> = WeightedLru::new(1_000_000, 2);
        small.insert(1, 1, 1);
        small.insert(2, 2, 1);
        small.insert(3, 3, 1);
        assert_eq!(small.len(), 2);
        assert!(!small.contains(&1));
        // An oversize item is rejected without evicting everything.
        small.insert(99, 99, 2_000_000);
        assert!(!small.contains(&99));
        assert_eq!(small.len(), 2);
    }

    #[test]
    fn replacing_a_key_updates_weight_and_recency() {
        let mut c: WeightedLru<u32, &'static str> = WeightedLru::new(100, 4);
        c.insert(7, "a", 30);
        c.insert(8, "b", 30);
        c.insert(7, "c", 30);
        assert_eq!(c.len(), 2);
        assert_eq!(c.weight(), 60);
        assert_eq!(c.get(&7), Some("c"));
        let stats = c.stats();
        assert_eq!(stats.entries, 2);
        assert_eq!(stats.bytes, 60);
        assert!(stats.hits >= 1);
        c.set_budget(30, 4);
        assert_eq!(c.len(), 1);
        assert_eq!(c.get(&7), Some("c"));
        c.clear();
        assert!(c.is_empty());
        assert_eq!(c.weight(), 0);
    }
}
