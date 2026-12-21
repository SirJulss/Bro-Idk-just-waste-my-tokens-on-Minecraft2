//! The L4 envelope asks for the very same L3 support as the finer mesh,
//! often in overlapping aprons or on another vertical slice. Keep recent
//! interior support rows, never material, edits, or a cell's owner decision.
use crate::region::Region;
use cp_core::face::Face;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI32, Ordering},
    },
};

const SIDE: i64 = 16;
const SLOTS: usize = (SIDE * SIDE) as usize;
const CAPACITY: usize = 8192; // at most 8 MiB of support rows
type Tile = [AtomicI32; SLOTS];
type Key = (u8, Face, i64, i64);

#[derive(Default, Debug)]
pub(in crate::land) struct Support(Mutex<Pages>);

#[derive(Default, Debug)]
struct Pages {
    tiles: BTreeMap<Key, Arc<Tile>>,
    order: VecDeque<Key>,
}

pub(in crate::land) struct Window {
    x0: i64,
    z0: i64,
    pitch: usize,
    tiles: Vec<Arc<Tile>>,
}

impl Support {
    // Take references under one short lock per chart. Neither evaluation nor
    // cancellation runs under the lock. Jobs in flight survive FIFO eviction.
    pub(in crate::land) fn window(&self, l: u8, face: Face, b: Region) -> Option<Window> {
        if !(3..=6).contains(&l) || b.extent(0) > 256 || b.extent(2) > 256 {
            return None;
        }
        // Include the one-column secants used to classify surface material.
        let [x0, z0] = [0, 2].map(|i| (b.min[i] - 1).div_euclid(SIDE));
        let [x1, z1] = [0, 2].map(|i| b.max[i].div_euclid(SIDE));
        let pitch = (x1 - x0 + 1) as usize;
        let mut tiles = Vec::with_capacity(pitch * (z1 - z0 + 1) as usize);
        let mut pages = self.0.lock().expect("support cache lock");
        for z in z0..=z1 {
            for x in x0..=x1 {
                let key = (l, face, x, z);
                if let Some(tile) = pages.tiles.get(&key) {
                    tiles.push(tile.clone());
                    continue;
                }
                if pages.order.len() == CAPACITY {
                    let old = pages.order.pop_front().expect("full support cache");
                    pages.tiles.remove(&old);
                }
                let tile = Arc::new([const { AtomicI32::new(i32::MIN) }; SLOTS]);
                pages.tiles.insert(key, tile.clone());
                pages.order.push_back(key);
                tiles.push(tile);
            }
        }
        Some(Window {
            x0,
            z0,
            pitch,
            tiles,
        })
    }
}

impl Window {
    pub(in crate::land) fn at(&self, x: i64, z: i64, sample: impl FnOnce() -> i64) -> i64 {
        let page = (x.div_euclid(SIDE) - self.x0) as usize
            + self.pitch * (z.div_euclid(SIDE) - self.z0) as usize;
        let slot = &self.tiles[page][(x.rem_euclid(SIDE) + z.rem_euclid(SIDE) * SIDE) as usize];
        // One immutable source owns this cache. Racing fills produce exactly
        // the same integer and no dependent data requires a memory fence.
        let row = slot.load(Ordering::Relaxed);
        if row != i32::MIN {
            return i64::from(row);
        }
        let row = sample();
        slot.store(
            i32::try_from(row).expect("covered row fits the lattice"),
            Ordering::Relaxed,
        );
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eviction_recomputes_without_recycling_a_live_jobs_storage() {
        let support = Support::default();
        let window = |i: usize| {
            let x = SIDE * i as i64 + 2;
            let b = Region::new([x, 0, 3], [x + 1, 1, 4]);
            support.window(3, Face::PosZ, b).unwrap()
        };
        let retained = window(0);
        assert_eq!(retained.at(2, 3, || 417), 417);
        assert_eq!(window(0).at(2, 3, || panic!("cache miss")), 417);
        for i in 1..=CAPACITY {
            let _ = window(i);
        }
        assert_eq!(support.0.lock().unwrap().tiles.len(), CAPACITY);
        let fresh = window(0);
        assert!(!Arc::ptr_eq(&retained.tiles[0], &fresh.tiles[0]));
        assert_eq!(fresh.at(2, 3, || 417), 417);
        assert_eq!(retained.at(2, 3, || panic!("evicted job")), 417);
    }
}
