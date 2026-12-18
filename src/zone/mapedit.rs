//! An editable CoDOL (QA 3.3.3.3 / 3.19) map zone: the opened zone, the map source read from it, an undo history of working
//! sources and the write-back. The map view and `--map2zone` share this; nothing here depends on the GUI.
//!
//! Edits are made on [`MapEdit::source_mut`] between [`MapEdit::checkpoint`] calls, so one checkpoint is one undo step (a
//! whole gizmo drag, not one mouse move). Nothing is written until [`MapEdit::save`].

use super::{Zone, fastfile, mapwrite, mapsrc};
use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::path::Path;

/// How many edits [`MapEdit`] can undo.
pub const UNDO_DEPTH: usize = 64;

/// Undo/redo over whole-state snapshots. [`History::checkpoint`] records the state *before* a change; [`History::undo`]
/// swaps the last checkpoint in and keeps the state it replaced so [`History::redo`] can return to it. A new checkpoint
/// forgets the redo branch, and the oldest state falls off when `limit` is reached.
#[derive(Debug)]
pub struct History<T> {
    undo: VecDeque<T>,
    redo: Vec<T>,
    limit: usize,
}

impl<T: Clone> History<T> {
    pub fn new(limit: usize) -> Self {
        Self { undo: VecDeque::new(), redo: Vec::new(), limit: limit.max(1) }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// `(undo, redo)` entries held.
    pub fn depth(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }

    pub fn checkpoint(&mut self, state: &T) {
        if self.undo.len() == self.limit {
            self.undo.pop_front();
        }
        self.undo.push_back(state.clone());
        self.redo.clear();
    }

    pub fn undo(&mut self, current: &mut T) -> bool {
        let Some(previous) = self.undo.pop_back() else { return false };
        self.redo.push(std::mem::replace(current, previous));
        true
    }

    pub fn redo(&mut self, current: &mut T) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        if self.undo.len() == self.limit {
            self.undo.pop_front();
        }
        self.undo.push_back(std::mem::replace(current, next));
        true
    }
}

/// One editable map zone. The zone is what [`Self::plan`] diffs against; the working source is what the editor changes.
pub struct MapEdit {
    name: String,
    version: u32,
    container: fastfile::Container,
    zone: Zone,
    /// `mapsrc::read` of [`Self::zone`]: the offsets of everything an edit rewrites and the content to diff against.
    baseline: mapsrc::MapSource,
    map: mapsrc::MapSource,
    history: History<mapsrc::MapSource>,
    dirty: bool,
}

impl MapEdit {
    /// Opens a zone's map source for editing. A zone without a collision map still opens when its type-42 addon record has
    /// entity text; [`Self::read_only`] is then true and [`Self::save`] refuses it.
    pub fn open(path: &Path, key: &fastfile::ArchiveKey) -> Result<MapEdit> {
        let opened = fastfile::open(path, key)?;
        let zone = Zone::from_image(opened.version, opened.image)?;
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let map = mapsrc::read(&zone, &name)?;
        Ok(MapEdit {
            name,
            version: opened.version,
            container: opened.container,
            zone,
            baseline: map.clone(),
            map,
            history: History::new(UNDO_DEPTH),
            dirty: false,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether this zone can be written back. A type-42 addon zone holds only entity text, so the editor shows it but
    /// [`Self::save`] refuses it.
    pub fn read_only(&self) -> bool {
        !self.map.collision
    }

    pub fn zone(&self) -> &Zone {
        &self.zone
    }

    /// The map source as the zone holds it: what [`Self::plan`] diffs the working copy against.
    pub fn baseline(&self) -> &mapsrc::MapSource {
        &self.baseline
    }

    /// Runs engine-agnostic pre-save integrity checks against the working map source.
    pub fn validate(&self) -> super::backend::PreSaveReport {
        super::backend::validate_map_source(&self.map)
    }

    pub fn source(&self) -> &mapsrc::MapSource {
        &self.map
    }

    /// The working map source, to change. Marks the document dirty; call [`Self::checkpoint`] before the first change of a
    /// gesture so one undo step restores the whole gesture.
    pub fn source_mut(&mut self) -> &mut mapsrc::MapSource {
        self.dirty = true;
        &mut self.map
    }

    /// Records the working source as the way back from the changes about to be made.
    pub fn checkpoint(&mut self) {
        self.history.checkpoint(&self.map);
    }

    pub fn undo(&mut self) -> bool {
        let changed = self.history.undo(&mut self.map);
        self.dirty |= changed;
        changed
    }

    pub fn redo(&mut self) -> bool {
        let changed = self.history.redo(&mut self.map);
        self.dirty |= changed;
        changed
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// `(undo, redo)` entries held.
    pub fn undo_depth(&self) -> (usize, usize) {
        self.history.depth()
    }

    /// Whether the working source differs from what was last saved or opened.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// What writing the working source would change.
    pub fn plan(&self) -> Result<mapwrite::Plan> {
        mapwrite::plan(&self.zone, &self.baseline, &self.map)
    }

    /// Writes the working source to `out` (unsigned), then makes the written zone the new starting point: later plans diff
    /// against it, and the saved revision becomes the newest undo state. A structural static model change is staged first when
    /// the same save also edits entities or brushes.
    pub fn save(&mut self, out: &Path) -> Result<mapwrite::Plan> {
        let (plan, image) = mapwrite::build(&self.zone, self.version, &self.baseline, &self.map)?;
        let mut container = self.container.clone();
        container.signed = false;
        std::fs::write(out, fastfile::seal(&image, self.version, &container)?).with_context(|| format!("writing {}", out.display()))?;
        // The offsets in the working source point into the old image; only the content matters from here, and the
        // baseline (whose offsets `plan` uses) is read again from the zone just written.
        self.zone = Zone::from_image(self.version, image)?;
        self.baseline = mapsrc::read(&self.zone, &self.name)?;
        self.dirty = false;
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::History;

    #[test]
    fn undo_and_redo_walk_the_checkpoints() {
        let mut h = History::new(8);
        let mut state = 0;
        h.checkpoint(&state);
        state = 1;
        h.checkpoint(&state);
        state = 2;

        assert!(h.undo(&mut state) && state == 1);
        assert!(h.undo(&mut state) && state == 0);
        assert!(!h.undo(&mut state), "nothing left to undo");
        assert_eq!(state, 0);

        assert!(h.redo(&mut state) && state == 1);
        assert!(h.redo(&mut state) && state == 2);
        assert!(!h.redo(&mut state), "nothing left to redo");
        assert_eq!(state, 2);
    }

    #[test]
    fn a_new_checkpoint_forgets_the_redo_branch() {
        let mut h = History::new(8);
        let mut state = 0;
        h.checkpoint(&state);
        state = 1;
        assert!(h.undo(&mut state) && state == 0);
        assert!(h.can_redo());

        h.checkpoint(&state);
        state = 2;
        assert!(!h.can_redo(), "a new edit must not be followable by an older redo");
        assert!(h.undo(&mut state) && state == 0);
    }

    #[test]
    fn the_oldest_state_falls_off_at_the_limit() {
        let mut h = History::new(2);
        let mut state = 0;
        h.checkpoint(&state);
        state = 1;
        h.checkpoint(&state);
        state = 2;
        h.checkpoint(&state);
        state = 3;

        assert_eq!(h.depth(), (2, 0));
        assert!(h.undo(&mut state) && state == 2);
        assert!(h.undo(&mut state) && state == 1);
        assert!(!h.undo(&mut state), "the state before 1 was evicted");
    }
}
