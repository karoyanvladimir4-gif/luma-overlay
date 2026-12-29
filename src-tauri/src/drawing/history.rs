//! Snapshot-based undo/redo history.
//!
//! Scene objects are small vectors; cloning them makes every operation
//! (create, move, resize, rotate, erase, text edit, paste, clear) trivially
//! correct and atomic, with bounded memory via `limit`.

use super::objects::{Object, ObjectGeometry, ShapeData, ShapeGeometry, StrokePoint};

/// A complete undo/redo snapshot: the objects of one canvas plus the marker
/// counter at that moment. Tracking `next_marker` keeps marker numbers unique
/// across "Clear all" → Undo cycles.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneSnapshot {
    pub objects: Vec<Object>,
    pub next_marker: u32,
}

impl SceneSnapshot {
    pub fn new(objects: Vec<Object>, next_marker: u32) -> Self {
        Self {
            objects,
            next_marker,
        }
    }
}

/// Rough in-memory footprint of a scene snapshot in bytes. Heap buffers inside
/// objects (stroke points, freeform vertices, text, font family names) are
/// counted at their allocated capacity, so the memory budget tracks the real
/// cost of keeping many snapshots.
pub fn estimate_scene_bytes(objects: &[Object]) -> usize {
    let base = std::mem::size_of_val(objects);
    let heap: usize = objects
        .iter()
        .map(|o| match &o.geometry {
            ObjectGeometry::Stroke(s) => s.points.capacity() * std::mem::size_of::<StrokePoint>(),
            ObjectGeometry::Text(t) => t.text.capacity() + t.font_family.capacity() + 96,
            ObjectGeometry::Sticky(s) => s.text.capacity() + 96,
            ObjectGeometry::Shape(ShapeData {
                geometry: ShapeGeometry::Freeform(points),
                ..
            }) => points.capacity() * std::mem::size_of::<super::geometry::Point>(),
            // Marker labels are small heap strings.
            ObjectGeometry::Marker(m) => m.label.capacity() + 32,
            // Embedded image payloads dominate history memory when present.
            ObjectGeometry::Image(i) => i.data.capacity() + 96,
            _ => 0,
        })
        .sum();
    base.saturating_add(heap)
}

fn stack_bytes(stack: &[SceneSnapshot]) -> usize {
    stack
        .iter()
        .map(|snap| estimate_scene_bytes(&snap.objects))
        .sum()
}

/// Drop oldest snapshots from `stack` (never below `min_keep`) until at least
/// `need_remove` estimated bytes have been freed. One `drain` shifts the
/// remaining elements once, so trimming is O(n) rather than O(n²).
fn drop_oldest_bytes(stack: &mut Vec<SceneSnapshot>, min_keep: usize, need_remove: usize) -> usize {
    let max_drop = stack.len().saturating_sub(min_keep);
    let mut drop_count = 0;
    let mut removed = 0usize;
    while drop_count < max_drop && removed < need_remove {
        removed = removed.saturating_add(estimate_scene_bytes(&stack[drop_count].objects));
        drop_count += 1;
    }
    if drop_count > 0 {
        stack.drain(0..drop_count);
    }
    removed
}

fn trim_steps(stack: &mut Vec<SceneSnapshot>, limit: usize) -> usize {
    if stack.len() > limit {
        stack.drain(0..stack.len() - limit);
    }
    stack_bytes(stack)
}

#[derive(Clone, Debug)]
pub struct History {
    undo_stack: Vec<SceneSnapshot>,
    redo_stack: Vec<SceneSnapshot>,
    limit: usize,
    memory_budget: usize,
}

impl History {
    pub fn new(limit: usize) -> Self {
        Self::with_budget(limit, usize::MAX)
    }

    /// History bounded by both a step count and a memory budget (in bytes).
    pub fn with_budget(limit: usize, memory_budget: usize) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            limit: limit.max(1),
            memory_budget: memory_budget.max(1),
        }
    }

    /// Enforce the step limit and the *shared* memory budget across both
    /// stacks. Oldest redo snapshots are discarded first, then oldest undo
    /// snapshots; if only one snapshot fits at all, undo is preferred. Only a
    /// single snapshot larger than the whole budget may exceed it (otherwise
    /// undo/redo would immediately be impossible).
    fn trim_all(&mut self) {
        let mut used = trim_steps(&mut self.undo_stack, self.limit)
            .saturating_add(trim_steps(&mut self.redo_stack, self.limit));
        if used <= self.memory_budget {
            return;
        }
        if self.redo_stack.len() > 1 {
            let removed = drop_oldest_bytes(
                &mut self.redo_stack,
                1,
                used.saturating_sub(self.memory_budget),
            );
            used = used.saturating_sub(removed);
        }
        if used > self.memory_budget && self.undo_stack.len() > 1 {
            let removed = drop_oldest_bytes(
                &mut self.undo_stack,
                1,
                used.saturating_sub(self.memory_budget),
            );
            used = used.saturating_sub(removed);
        }
        if used > self.memory_budget && !self.undo_stack.is_empty() && !self.redo_stack.is_empty() {
            // Both stacks hold only their newest snapshot and together they
            // exceed the budget: keep the undo snapshot, drop redo.
            self.redo_stack.clear();
        }
    }

    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.max(1);
        self.trim_all();
    }

    /// Change the memory budget; existing snapshots are trimmed immediately.
    pub fn set_memory_budget(&mut self, memory_budget: usize) {
        self.memory_budget = memory_budget.max(1);
        self.trim_all();
    }

    pub fn memory_budget(&self) -> usize {
        self.memory_budget
    }

    /// Approximate bytes currently held by both stacks.
    pub fn memory_used(&self) -> usize {
        stack_bytes(&self.undo_stack) + stack_bytes(&self.redo_stack)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    /// Record the state *before* a mutation. Clears the redo branch. The marker
    /// counter is not tracked (0 = keep the live counter); engine code uses
    /// [`record_scene`](Self::record_scene).
    pub fn record(&mut self, before: Vec<Object>) {
        self.record_scene(SceneSnapshot {
            objects: before,
            next_marker: 0,
        });
    }

    /// Record a full snapshot (objects + marker counter). Clears the redo branch.
    pub fn record_scene(&mut self, before: SceneSnapshot) {
        self.undo_stack.push(before);
        self.redo_stack.clear();
        self.trim_all();
    }

    pub fn undo(&mut self, current: &mut Vec<Object>) -> bool {
        match self.undo_stack.pop() {
            Some(previous) => {
                let now = std::mem::replace(current, previous.objects);
                self.redo_stack.push(SceneSnapshot {
                    objects: now,
                    next_marker: previous.next_marker,
                });
                self.trim_all();
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self, current: &mut Vec<Object>) -> bool {
        match self.redo_stack.pop() {
            Some(next) => {
                let now = std::mem::replace(current, next.objects);
                self.undo_stack.push(SceneSnapshot {
                    objects: now,
                    next_marker: next.next_marker,
                });
                self.trim_all();
                true
            }
            None => false,
        }
    }

    /// Undo for a full [`SceneSnapshot`]: restores both the objects and the
    /// marker counter recorded with them.
    pub fn undo_scene(&mut self, current: &mut SceneSnapshot) -> bool {
        match self.undo_stack.pop() {
            Some(previous) => {
                let now = std::mem::replace(current, previous);
                self.redo_stack.push(now);
                self.trim_all();
                true
            }
            None => false,
        }
    }

    /// Redo for a full [`SceneSnapshot`].
    pub fn redo_scene(&mut self, current: &mut SceneSnapshot) -> bool {
        match self.redo_stack.pop() {
            Some(next) => {
                let now = std::mem::replace(current, next);
                self.undo_stack.push(now);
                self.trim_all();
                true
            }
            None => false,
        }
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    /// Drop only the redo branch (used when an ambiguity choice mutates the
    /// latest committed object in place).
    pub fn clear_redo(&mut self) {
        self.redo_stack.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::objects::{
        FreehandKind, ObjectGeometry, StrokeData, StrokePoint, TipShape,
    };

    fn obj(id: u64, x: f32) -> Object {
        Object::new(
            id,
            ObjectGeometry::Stroke(StrokeData {
                kind: FreehandKind::Pen,
                points: vec![StrokePoint::new(x, 0.0, 1.0)],
                width: 2.0,
                tip: TipShape::Round,
                speed_sensitive: false,
                seed: 0,
            }),
            [255, 255, 255],
            1.0,
        )
    }

    #[test]
    fn undo_and_redo_restore_exact_state() {
        let mut h = History::new(10);
        let mut scene = vec![obj(1, 0.0)];
        h.record(scene.clone());
        scene.push(obj(2, 10.0));
        assert_eq!(scene.len(), 2);
        assert!(h.undo(&mut scene));
        assert_eq!(scene.len(), 1);
        assert!(h.can_redo());
        assert!(h.redo(&mut scene));
        assert_eq!(scene.len(), 2);
        assert!(!h.can_redo());
    }

    #[test]
    fn new_action_clears_redo_branch() {
        let mut h = History::new(10);
        let mut scene = vec![];
        h.record(scene.clone());
        scene.push(obj(1, 0.0));
        h.undo(&mut scene);
        assert!(h.can_redo());
        h.record(scene.clone());
        scene.push(obj(2, 5.0));
        assert!(!h.can_redo());
    }

    #[test]
    fn limit_is_enforced() {
        let mut h = History::new(3);
        let mut scene = vec![];
        for i in 0..10 {
            h.record(scene.clone());
            scene.push(obj(i, i as f32));
        }
        assert_eq!(h.undo_depth(), 3);
        let mut undos = 0;
        while h.undo(&mut scene) {
            undos += 1;
        }
        assert_eq!(undos, 3);
        assert_eq!(scene.len(), 7);
    }

    #[test]
    fn undo_on_empty_history_returns_false() {
        let mut h = History::new(5);
        let mut scene = vec![obj(1, 0.0)];
        assert!(!h.undo(&mut scene));
        assert!(!h.redo(&mut scene));
        assert_eq!(scene.len(), 1);
    }

    #[test]
    fn set_limit_trims_old_entries() {
        let mut h = History::new(10);
        let mut scene = vec![];
        for i in 0..8 {
            h.record(scene.clone());
            scene.push(obj(i, 0.0));
        }
        h.set_limit(2);
        assert_eq!(h.undo_depth(), 2);
    }

    fn heavy_obj(id: u64, points: usize) -> Object {
        let pts: Vec<StrokePoint> = (0..points)
            .map(|i| StrokePoint::new(i as f32, (i % 7) as f32, 1.0))
            .collect();
        Object::new(
            id,
            ObjectGeometry::Stroke(StrokeData {
                kind: FreehandKind::Pen,
                points: pts,
                width: 2.0,
                tip: TipShape::Round,
                speed_sensitive: false,
                seed: 0,
            }),
            [255, 255, 255],
            1.0,
        )
    }

    #[test]
    fn estimate_scene_bytes_counts_points_labels_and_text() {
        assert_eq!(estimate_scene_bytes(&[]), 0);
        let small = estimate_scene_bytes(&[obj(1, 0.0)]);
        let heavy = estimate_scene_bytes(&[heavy_obj(2, 500)]);
        assert!(small > 0);
        assert!(
            heavy >= small + 499 * std::mem::size_of::<StrokePoint>(),
            "heavy={heavy} small={small}"
        );
        let a = estimate_scene_bytes(&[heavy_obj(1, 100)]);
        let b = estimate_scene_bytes(&[heavy_obj(1, 200)]);
        assert!(b > a);
    }

    #[test]
    fn memory_budget_drops_oldest_undo_snapshots() {
        // Scene A has 200 points, scene B has 10 points. A single A snapshot
        // costs most of the budget, so only a couple of snapshots can survive.
        let a_scene = vec![heavy_obj(1, 200)];
        let b_scene = vec![heavy_obj(1, 10)];
        let a_bytes = estimate_scene_bytes(&a_scene);
        let b_bytes = estimate_scene_bytes(&b_scene);
        assert!(a_bytes > b_bytes);
        let budget = a_bytes * 2 + b_bytes / 2; // fits two A snapshots (+small), not three
        let mut h = History::with_budget(1000, budget);
        let mut scene = Vec::new();
        // Record 6 states alternating sizes.
        for i in 0..6 {
            h.record(if i % 2 == 0 {
                a_scene.clone()
            } else {
                b_scene.clone()
            });
            scene = if i % 2 == 0 {
                a_scene.clone()
            } else {
                b_scene.clone()
            };
        }
        assert!(h.undo_depth() < 6, "budget should have trimmed the stack");
        assert!(
            h.memory_used() <= budget,
            "used {} > budget {budget}",
            h.memory_used()
        );
        assert!(h.undo_depth() >= 1);
        // Every surviving undo must still restore a consistent scene.
        let mut steps = 0;
        while h.undo(&mut scene) {
            steps += 1;
        }
        assert_eq!(steps, h.redo_depth());
        assert!(h.memory_used() <= budget + estimate_scene_bytes(&scene));
        let mut redone = 0;
        while h.redo(&mut scene) {
            redone += 1;
        }
        assert_eq!(redone, steps);
    }

    #[test]
    fn step_limit_still_wins_even_with_large_budget() {
        let mut h = History::with_budget(4, 1024 * 1024 * 1024);
        let mut scene = vec![];
        for i in 0..20 {
            h.record(scene.clone());
            scene.push(obj(i, i as f32));
        }
        assert_eq!(h.undo_depth(), 4);
        assert!(h.memory_used() < 1024 * 1024);
    }

    #[test]
    fn a_single_oversized_snapshot_is_kept_so_undo_still_works() {
        let mut h = History::with_budget(10, 1); // absurdly small budget
        let mut scene = vec![];
        h.record(vec![heavy_obj(1, 2000)]);
        scene.push(obj(2, 1.0));
        assert_eq!(h.undo_depth(), 1, "the only snapshot must survive");
        assert!(h.undo(&mut scene));
        assert_eq!(scene.len(), 1);
        assert_eq!(scene[0].id, 1, "undo restored the recorded heavy snapshot");
        // Redo stack is subject to the same rule and keeps its only entry.
        assert!(h.can_redo());
        assert!(h.redo(&mut scene));
        assert_eq!(scene.len(), 1);
        assert_eq!(scene[0].id, 2, "redo brought back the later scene");
    }

    #[test]
    fn set_memory_budget_and_limit_trim_both_stacks_immediately() {
        let mut h = History::with_budget(100, 1024 * 1024);
        let mut scene = vec![];
        for i in 0..10 {
            h.record(vec![heavy_obj(i, 50)]);
            scene.push(heavy_obj(i, 50));
        }
        assert!(h.undo(&mut scene));
        assert!(h.undo(&mut scene));
        assert_eq!(h.redo_depth(), 2);
        let unit = estimate_scene_bytes(&[heavy_obj(0, 50)]).max(1);
        h.set_memory_budget(unit * 4);
        assert_eq!(
            h.undo_depth(),
            3,
            "shared budget keeps 3 undo snapshots next to 1 redo snapshot"
        );
        // The redo stack held a 10-object snapshot and a 1-object snapshot; the huge
        // older one is dropped, leaving the newest single snapshot.
        assert_eq!(h.redo_depth(), 1);
        assert!(
            h.memory_used() <= unit * 4,
            "combined undo+redo bytes must respect the shared budget"
        );
        h.set_limit(1);
        assert_eq!(h.undo_depth(), 1);
        assert_eq!(h.redo_depth(), 1);
        h.set_memory_budget(unit);
        assert_eq!(h.undo_depth(), 1, "a single snapshot is always kept");
        assert_eq!(
            h.redo_depth(),
            0,
            "with only room for one snapshot, undo is preferred over redo"
        );
        assert!(h.memory_used() <= unit * 2);
    }

    #[test]
    fn shared_budget_spans_undo_and_redo_stacks() {
        let a = vec![heavy_obj(1, 300)];
        let b = vec![heavy_obj(2, 60)];
        let a_bytes = estimate_scene_bytes(&a);
        let b_bytes = estimate_scene_bytes(&b);
        assert!(a_bytes > b_bytes * 2);
        let mut h = History::with_budget(1000, a_bytes * 4);
        for _ in 0..3 {
            h.record(a.clone());
        }
        h.record(b.clone());
        let mut scene = a.clone();
        assert!(h.undo(&mut scene));
        assert!(
            h.can_undo() && h.can_redo(),
            "both stacks must be populated"
        );
        // Shrink the single shared budget below the combined size of the two
        // stacks (which would each individually fit the old per-stack budget).
        let budget = a_bytes * 2 + b_bytes / 2;
        h.set_memory_budget(budget);
        let entries = h.undo_depth() + h.redo_depth();
        assert!(
            h.memory_used() <= budget || entries == 1,
            "used {} > shared budget {budget} with {entries} entries",
            h.memory_used()
        );
        // Trim again with enough room for several entries: shared budget holds.
        h.set_memory_budget(a_bytes * 3);
        let entries = h.undo_depth() + h.redo_depth();
        assert!(h.memory_used() <= a_bytes * 3 || entries == 1);
        // Every surviving entry still behaves (no panics, consistent roots).
        let mut undos = 0;
        while h.undo(&mut scene) {
            undos += 1;
            assert!(undos < 100);
        }
        let mut redos = 0;
        while h.redo(&mut scene) {
            redos += 1;
            assert!(redos < 100);
        }
        assert_eq!(redos, h.undo_depth());
    }

    #[test]
    fn scene_snapshots_restore_the_marker_counter() {
        let mut h = History::new(10);
        let mut scene = SceneSnapshot::new(vec![obj(1, 0.0)], 4);
        // "Clear all": records the pre-clear scene and resets the counter.
        h.record_scene(scene.clone());
        scene.objects.clear();
        scene.next_marker = 1;
        assert!(h.undo_scene(&mut scene));
        assert_eq!(scene.objects.len(), 1);
        assert_eq!(scene.next_marker, 4, "undo restores the marker counter");
        assert!(h.redo_scene(&mut scene));
        assert!(scene.objects.is_empty());
        assert_eq!(scene.next_marker, 1, "redo replays the post-clear state");
        assert!(h.undo_scene(&mut scene));
        assert_eq!(scene.next_marker, 4);
    }

    #[test]
    fn estimate_scene_bytes_counts_font_family_and_capacities() {
        use crate::config::settings::TextAlign;
        use crate::drawing::objects::TextData;
        let short = Object::new(
            1,
            ObjectGeometry::Text(TextData {
                position: crate::drawing::geometry::Point::new(0.0, 0.0),
                text: "Hi".into(),
                font_family: "A".into(),
                size: 12.0,
                bold: false,
                align: TextAlign::Left,
                stretch_x: 1.0,
                layout_size: [10.0, 12.0],
            }),
            [255, 255, 255],
            1.0,
        );
        let long_family = Object::new(
            1,
            ObjectGeometry::Text(TextData {
                position: crate::drawing::geometry::Point::new(0.0, 0.0),
                text: "Hi".into(),
                font_family: "A".repeat(64),
                size: 12.0,
                bold: false,
                align: TextAlign::Left,
                stretch_x: 1.0,
                layout_size: [10.0, 12.0],
            }),
            [255, 255, 255],
            1.0,
        );
        let a = estimate_scene_bytes(&[short]);
        let b = estimate_scene_bytes(&[long_family]);
        assert!(
            b >= a + 60,
            "font family bytes must be accounted for: {a} vs {b}"
        );
    }

    #[test]
    fn trimming_many_old_snapshots_is_fast_and_ordered() {
        let mut h = History::with_budget(5000, 1);
        let light = vec![obj(1, 0.0)];
        let single = estimate_scene_bytes(&light);
        for i in 0..2000u64 {
            let mut snap = light.clone();
            snap[0].id = i;
            h.record(snap);
        }
        assert_eq!(h.undo_depth(), 1);
        assert!(h.memory_used() <= single.max(1) || h.undo_depth() == 1);
        let mut scene = Vec::new();
        assert!(h.undo(&mut scene));
        assert_eq!(scene[0].id, 1999, "newest snapshot is retained");
    }
}
