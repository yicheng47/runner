//! Kitty graphics texture cache, background decoding, and paint-band layout.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(test)]
use std::sync::Condvar;
use std::sync::{Arc, Mutex};

use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Bounds, ContentMask, Corners, Entity,
    EntityId, EventEmitter, Global, Pixels, RenderImage, Task, Window,
};
use runner_app::terminal_resize::device_cell_size;
use runner_terminal::terminal::{LiveImageKey, MirrorGraphicsObserver, TerminalMirror};
use runner_terminal::{CellSize, KittyImageFormat, KittyImagePixels, ViewportSnapshot};

use super::element::TerminalInteraction;

/// Threshold separating images painted behind cell backgrounds (`z < Z_BELOW_CELL_BG`)
/// from images painted between cell backgrounds and text (`Z_BELOW_CELL_BG <= z < 0`).
pub(crate) const Z_BELOW_CELL_BG: i32 = -1_073_741_824;

pub(crate) type TextureKey = (u32, u64);
pub(crate) type PaneKey = (AnyWindowHandle, EntityId);
type LineageId = (u64, u32);
type DecodedTexture = (u32, u32, Arc<RenderImage>);
type DecodedBatchItem = (TextureKey, u64, Option<DecodedTexture>);
type ReleasedImage = (TextureKey, Arc<RenderImage>);
type SourceRect = (u32, u32, u32, u32);

struct ReleaseRequest {
    mirror_id: u64,
    images: Vec<ReleasedImage>,
    invalidate_views: bool,
}

/// RAII reservation keeping textures referenced by a `GridPrepaint` alive in
/// `TextureStore` until `TerminalElement::paint` consumes them or the prepaint
/// is dropped/cancelled without painting.
pub(crate) struct PrepaintGuard {
    store: Arc<TextureStore>,
    mirror_id: u64,
    keys: Vec<TextureKey>,
}

impl PrepaintGuard {
    pub(crate) fn empty(store: Arc<TextureStore>, mirror_id: u64) -> Self {
        Self {
            store,
            mirror_id,
            keys: Vec::new(),
        }
    }

    pub(crate) fn take_keys(mut self) -> Vec<TextureKey> {
        std::mem::take(&mut self.keys)
    }
}

impl Drop for PrepaintGuard {
    fn drop(&mut self) {
        if !self.keys.is_empty() {
            let keys = std::mem::take(&mut self.keys);
            self.store.cancel_prepaint(self.mirror_id, &keys);
        }
    }
}

#[derive(Clone)]
pub(crate) struct PaintedFallback {
    pub(crate) image_generation: u64,
    pub(crate) image_bounds: Bounds<Pixels>,
    pub(crate) image: Arc<RenderImage>,
}

#[derive(Clone)]
pub(crate) struct PaintedImage {
    pub(crate) z: i32,
    pub(crate) image_id: u32,
    pub(crate) image_generation: u64,
    pub(crate) placement_id: u32,
    pub(crate) screen_lineage: u64,
    pub(crate) dest_bounds: Bounds<Pixels>,
    pub(crate) image_bounds: Bounds<Pixels>,
    pub(crate) image: Arc<RenderImage>,
    /// Prior successfully painted generation for this `(window, pane)` and
    /// image ID, drawn in the same paint pass if the replacement `paint_image`
    /// call fails so the frame never blanks.
    pub(crate) fallback: Option<PaintedFallback>,
    #[cfg(test)]
    pub(crate) is_fallback: bool,
}

#[derive(Clone)]
pub(crate) struct PaintOutcome {
    pub(crate) image_id: u32,
    pub(crate) image_generation: u64,
    pub(crate) screen_lineage: u64,
    pub(crate) image: Arc<RenderImage>,
    pub(crate) ok: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MissingImage {
    pub(crate) image_id: u32,
    pub(crate) generation: u64,
    pub(crate) screen_lineage: u64,
}

struct CachedTexture {
    screen_lineage: u64,
    source_width: u32,
    source_height: u32,
    ever_painted: bool,
    last_source_rects: HashMap<u32, SourceRect>,
    image: Arc<RenderImage>,
}

#[derive(Default)]
struct PrunedTextures {
    presented: Vec<ReleasedImage>,
    unpresented: Vec<Arc<RenderImage>>,
    had_deleted_presented: bool,
}

#[derive(Default)]
struct MirrorCache {
    last_sync_seq: u64,
    textures: HashMap<TextureKey, CachedTexture>,
    /// O(1) index from `(screen_lineage, image_id)` to the newest cached
    /// generation currently in `textures`.
    by_lineage_id: HashMap<LineageId, u64>,
    live_keys: HashMap<TextureKey, u64>,
    /// Keys decoded/verified by `on_graphics_prepare` for a newly published
    /// snapshot that has not yet reached `on_graphics_commit`.
    prepared_uncommitted: HashSet<TextureKey>,
    /// Exact visible `(image_id, generation)` keys referenced by an active
    /// DECSET 2026 render hold's frozen published viewport, kept alive through
    /// hold release even if not yet painted when the hold opened.
    frozen_hold_keys: HashSet<TextureKey>,
    /// Refcount of outstanding `GridPrepaint` frames holding an `Arc<RenderImage>`
    /// for each texture between `prepaint` and `paint`/cancellation.
    pending_prepaints: HashMap<TextureKey, usize>,
    in_flight: HashMap<TextureKey, u64>,
    failed: HashSet<TextureKey>,
    /// Per `(window, pane_interaction)` index from `(screen_lineage, image_id)` to
    /// the generation(s) successfully painted in that pane's last frame.
    painted_by_pane: HashMap<PaneKey, HashMap<LineageId, Vec<u64>>>,
    viewers: Option<Arc<AtomicUsize>>,
    sync_open: Option<Arc<AtomicBool>>,
    /// Painted textures whose GPU atlas drop is deferred until an open
    /// DECSET 2026 synchronized update closes (DECRST or timeout).
    deferred_release: Vec<ReleasedImage>,
}

impl MirrorCache {
    fn drain_unreserved_textures(&mut self, force_all: bool) -> PrunedTextures {
        self.in_flight.clear();
        self.failed.clear();
        self.prepared_uncommitted.clear();
        self.frozen_hold_keys.clear();
        self.painted_by_pane.clear();
        self.by_lineage_id.clear();
        let mut pruned = PrunedTextures::default();
        if force_all || self.pending_prepaints.is_empty() {
            self.pending_prepaints.clear();
            for (key, cached) in self.textures.drain() {
                if cached.ever_painted {
                    pruned.presented.push((key, cached.image));
                    pruned.had_deleted_presented = true;
                } else {
                    pruned.unpresented.push(cached.image);
                }
            }
            return pruned;
        }
        self.textures.retain(|&key, cached| {
            if self.pending_prepaints.get(&key).copied().unwrap_or(0) > 0 {
                true
            } else {
                if cached.ever_painted {
                    pruned.presented.push((key, Arc::clone(&cached.image)));
                    pruned.had_deleted_presented = true;
                } else {
                    pruned.unpresented.push(Arc::clone(&cached.image));
                }
                false
            }
        });
        pruned
    }

    fn decrement_pending_prepaints(&mut self, keys: &[TextureKey]) {
        for &key in keys {
            if let Some(count) = self.pending_prepaints.get_mut(&key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.pending_prepaints.remove(&key);
                }
            }
        }
    }

    fn collect_releases(
        &mut self,
        pruned: PrunedTextures,
        defer_for_sync: bool,
    ) -> (Vec<ReleasedImage>, Vec<Arc<RenderImage>>, bool) {
        if defer_for_sync {
            self.deferred_release.extend(pruned.presented);
            (Vec::new(), pruned.unpresented, false)
        } else {
            let had_deferred = !self.deferred_release.is_empty();
            let mut to_release = std::mem::take(&mut self.deferred_release);
            to_release.extend(pruned.presented);
            (
                to_release,
                pruned.unpresented,
                pruned.had_deleted_presented || had_deferred,
            )
        }
    }

    fn insert_texture(&mut self, key: TextureKey, cached: CachedTexture) {
        let lineage_id = (cached.screen_lineage, key.0);
        self.textures.entry(key).or_insert(cached);
        self.by_lineage_id
            .entry(lineage_id)
            .and_modify(|best| {
                if key.1 > *best {
                    *best = key.1;
                }
            })
            .or_insert(key.1);
    }

    /// Evicts cached textures that are no longer live in linear time while:
    /// - keeping any generation prepared for a published snapshot not yet
    ///   committed by `on_graphics_commit`;
    /// - keeping any generation reserved by an outstanding `GridPrepaint`
    ///   between `prepaint` and `paint`/cancellation so uploaded atlas tiles
    ///   never lose their release owner;
    /// - keeping any generation still pinned as the last successfully painted
    ///   texture of a live `(window, pane)` for an image that has a live
    ///   replacement, until every affected pane paints its replacement;
    /// - keeping any painted texture during an open DECSET 2026 render hold so
    ///   repaints of the frozen snapshot never lose their texture;
    /// - keeping the newest stale generation matching an `in_flight` decode so
    ///   fallback avoids blank frames while decoding finishes.
    ///
    /// Unpainted superseded generations are discarded immediately, and deleted
    /// or evicted images (no live replacement) are released immediately outside
    /// a render hold once no prepaint holds them.
    fn prune_stale_textures(&mut self, hold_open: bool) -> PrunedTextures {
        let mut live_lineages: HashSet<LineageId> =
            HashSet::with_capacity(self.live_keys.len() + self.prepared_uncommitted.len());
        for (&(id, _), &lineage) in &self.live_keys {
            live_lineages.insert((lineage, id));
        }
        for &key in &self.prepared_uncommitted {
            if let Some(tex) = self.textures.get(&key) {
                live_lineages.insert((tex.screen_lineage, key.0));
            }
        }

        let mut pinned: HashSet<(u64, u32, u64)> = HashSet::new();
        for by_id in self.painted_by_pane.values() {
            for (&(lineage, id), gens) in by_id {
                for &generation in gens {
                    pinned.insert((lineage, id, generation));
                }
            }
        }

        let mut pending_lineages: HashSet<LineageId> = HashSet::with_capacity(self.in_flight.len());
        for (&(id, _), &lineage) in &self.in_flight {
            pending_lineages.insert((lineage, id));
        }

        let mut preserve_for_lineage: HashMap<LineageId, u64> =
            HashMap::with_capacity(pending_lineages.len());
        if !pending_lineages.is_empty() {
            for (&(id, generation), cached) in &self.textures {
                let lineage_id = (cached.screen_lineage, id);
                if !self.live_keys.contains_key(&(id, generation))
                    && !self.prepared_uncommitted.contains(&(id, generation))
                    && pending_lineages.contains(&lineage_id)
                {
                    preserve_for_lineage
                        .entry(lineage_id)
                        .and_modify(|best| {
                            if generation > *best {
                                *best = generation;
                            }
                        })
                        .or_insert(generation);
                }
            }
        }

        let mut pruned = PrunedTextures::default();
        let mut removed_deleted: Vec<(LineageId, u64)> = Vec::new();
        self.by_lineage_id.clear();
        self.textures.retain(|&key, cached| {
            let lineage_id = (cached.screen_lineage, key.0);
            let is_live =
                self.live_keys.contains_key(&key) || self.prepared_uncommitted.contains(&key);
            let is_frozen_hold = hold_open && self.frozen_hold_keys.contains(&key);
            let is_pending_prepaint = self.pending_prepaints.get(&key).copied().unwrap_or(0) > 0;
            let is_pinned = pinned.contains(&(cached.screen_lineage, key.0, key.1));
            let is_replacement = live_lineages.contains(&lineage_id);
            let keep = if is_live || is_frozen_hold || is_pending_prepaint {
                true
            } else if is_replacement {
                is_pinned || preserve_for_lineage.get(&lineage_id).copied() == Some(key.1)
            } else {
                hold_open && is_pinned
            };
            if keep {
                self.by_lineage_id
                    .entry(lineage_id)
                    .and_modify(|best| {
                        if key.1 > *best {
                            *best = key.1;
                        }
                    })
                    .or_insert(key.1);
                true
            } else {
                if !is_replacement {
                    removed_deleted.push((lineage_id, key.1));
                }
                if cached.ever_painted {
                    if !is_replacement {
                        pruned.had_deleted_presented = true;
                    }
                    pruned.presented.push((key, Arc::clone(&cached.image)));
                } else {
                    pruned.unpresented.push(Arc::clone(&cached.image));
                }
                false
            }
        });

        if !removed_deleted.is_empty() {
            for by_id in self.painted_by_pane.values_mut() {
                for &(lineage_id, generation) in &removed_deleted {
                    if let Some(gens) = by_id.get_mut(&lineage_id) {
                        gens.retain(|&g| g != generation);
                        if gens.is_empty() {
                            by_id.remove(&lineage_id);
                        }
                    }
                }
            }
            self.painted_by_pane.retain(|_, by_id| !by_id.is_empty());
        }

        pruned
    }
}

fn image_bounds_for_crop(
    dest_x: f32,
    dest_y: f32,
    dest_w: f32,
    dest_h: f32,
    tex_w: u32,
    tex_h: u32,
    crop: SourceRect,
) -> Bounds<Pixels> {
    let (src_x, src_y, src_w, src_h) = crop;
    let scale_x = dest_w / (src_w as f32);
    let scale_y = dest_h / (src_h as f32);
    let full_x = dest_x - (src_x as f32) * scale_x;
    let full_y = dest_y - (src_y as f32) * scale_y;
    let full_w = (tex_w as f32) * scale_x;
    let full_h = (tex_h as f32) * scale_y;
    Bounds::new(point(px(full_x), px(full_y)), size(px(full_w), px(full_h)))
}

fn resolve_crop(
    tex_w: u32,
    tex_h: u32,
    source_x: u32,
    source_y: u32,
    source_width: u32,
    source_height: u32,
    saved_crop: Option<SourceRect>,
) -> SourceRect {
    if source_width > 0
        && source_height > 0
        && source_x.saturating_add(source_width) <= tex_w
        && source_y.saturating_add(source_height) <= tex_h
    {
        (source_x, source_y, source_width, source_height)
    } else if let Some((x, y, w, h)) = saved_crop.filter(|&(x, y, w, h)| {
        w > 0 && h > 0 && x.saturating_add(w) <= tex_w && y.saturating_add(h) <= tex_h
    }) {
        (x, y, w, h)
    } else {
        (0, 0, tex_w, tex_h)
    }
}

#[cfg(test)]
type DecodeHook = Arc<dyn Fn(TextureKey) + Send + Sync>;
#[cfg(test)]
type AfterPublishHook = Arc<dyn Fn(u64) + Send + Sync>;

pub(crate) struct TextureStore {
    mirrors: Mutex<HashMap<u64, MirrorCache>>,
    release_tx: mpsc::UnboundedSender<ReleaseRequest>,
    direct_painted_windows: Arc<Mutex<HashMap<u64, HashSet<AnyWindowHandle>>>>,
    #[cfg(test)]
    decode_hook: Mutex<Option<DecodeHook>>,
    #[cfg(test)]
    post_read_hook: Mutex<Option<DecodeHook>>,
    #[cfg(test)]
    after_publish_hook: Mutex<Option<AfterPublishHook>>,
    #[cfg(test)]
    fail_paint_key: Mutex<Option<TextureKey>>,
    #[cfg(test)]
    released_count: AtomicUsize,
    #[cfg(test)]
    atlas_dropped_counts: Mutex<HashMap<TextureKey, usize>>,
    #[cfg(test)]
    state_change: (Mutex<u64>, Condvar),
}

impl TextureStore {
    fn new(
        release_tx: mpsc::UnboundedSender<ReleaseRequest>,
        direct_painted_windows: Arc<Mutex<HashMap<u64, HashSet<AnyWindowHandle>>>>,
    ) -> Self {
        Self {
            mirrors: Mutex::default(),
            release_tx,
            direct_painted_windows,
            #[cfg(test)]
            decode_hook: Mutex::default(),
            #[cfg(test)]
            post_read_hook: Mutex::default(),
            #[cfg(test)]
            after_publish_hook: Mutex::default(),
            #[cfg(test)]
            fail_paint_key: Mutex::default(),
            #[cfg(test)]
            released_count: AtomicUsize::new(0),
            #[cfg(test)]
            atlas_dropped_counts: Mutex::default(),
            #[cfg(test)]
            state_change: (Mutex::new(0), Condvar::new()),
        }
    }

    #[cfg(test)]
    fn notify_state_change(&self) {
        let mut seq = self.state_change.0.lock().unwrap();
        *seq = seq.wrapping_add(1);
        self.state_change.1.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn state_seq(&self) -> u64 {
        *self.state_change.0.lock().unwrap()
    }

    #[cfg(test)]
    pub(crate) fn wait_for_state_change(&self, since: u64, timeout: std::time::Duration) -> u64 {
        let guard = self.state_change.0.lock().unwrap();
        if *guard != since {
            return *guard;
        }
        let (guard, _) = self
            .state_change
            .1
            .wait_timeout_while(guard, timeout, |seq| *seq == since)
            .unwrap();
        *guard
    }

    #[cfg(test)]
    pub(crate) fn set_decode_hook(&self, hook: Option<DecodeHook>) {
        *self.decode_hook.lock().unwrap() = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_post_read_hook(&self, hook: Option<DecodeHook>) {
        *self.post_read_hook.lock().unwrap() = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_after_publish_hook(&self, hook: Option<AfterPublishHook>) {
        *self.after_publish_hook.lock().unwrap() = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_fail_paint_key(&self, key: Option<TextureKey>) {
        *self.fail_paint_key.lock().unwrap() = key;
    }

    #[cfg(test)]
    pub(crate) fn should_fail_paint(&self, key: TextureKey) -> bool {
        *self.fail_paint_key.lock().unwrap() == Some(key)
    }

    fn enqueue_release(&self, mirror_id: u64, images: Vec<ReleasedImage>, invalidate_views: bool) {
        if !images.is_empty() {
            let _ = self.release_tx.unbounded_send(ReleaseRequest {
                mirror_id,
                images,
                invalidate_views,
            });
            #[cfg(test)]
            self.notify_state_change();
        }
    }

    /// Re-checks each mirror's live DECSET 2026 synchronized-update state on
    /// the UI thread before invalidating views or dropping GPU atlas entries.
    fn filter_releasable_batches(
        &self,
        batches: HashMap<u64, (Vec<ReleasedImage>, bool)>,
    ) -> (Vec<u64>, Vec<ReleasedImage>) {
        let mut invalidate_mirrors = Vec::new();
        let mut images = Vec::new();
        let mut mirrors = self.mirrors.lock().unwrap();
        for (mirror_id, (batch, invalidate_views)) in batches {
            if batch.is_empty() {
                continue;
            }
            if let Some(entry) = mirrors.get_mut(&mirror_id) {
                let has_viewers = entry
                    .viewers
                    .as_ref()
                    .is_some_and(|v| v.load(Ordering::Acquire) > 0);
                let in_sync = entry
                    .sync_open
                    .as_ref()
                    .is_some_and(|s| s.load(Ordering::Acquire));
                if has_viewers && in_sync {
                    entry.deferred_release.extend(batch);
                    continue;
                }
            }
            if invalidate_views {
                invalidate_mirrors.push(mirror_id);
            }
            images.extend(batch);
        }
        (invalidate_mirrors, images)
    }

    /// Computes the three sorted paint bands solely from `snapshot.image_placements()`
    /// (produced by `GHOSTTY_RENDER_STATE_DATA_IMAGE_ITERATOR`) using the snapshot's
    /// own `session_cell_size()`, reserves every texture referenced by the returned
    /// bands in a `PrepaintGuard`, and returns any visible images not yet decoded.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_paint_bands(
        self: &Arc<Self>,
        mirror_id: u64,
        pane_key: PaneKey,
        snapshot: &ViewportSnapshot,
        pane_bounds: Bounds<Pixels>,
        cell_width: Pixels,
        line_height: Pixels,
        scale_factor: f32,
    ) -> ([Vec<PaintedImage>; 3], Vec<MissingImage>, PrepaintGuard) {
        let placements = snapshot.image_placements();
        if placements.is_empty() {
            return (
                Default::default(),
                Vec::new(),
                PrepaintGuard::empty(Arc::clone(self), mirror_id),
            );
        }

        let viewer_cw = f32::from(cell_width);
        let viewer_ch = f32::from(line_height);
        if !(viewer_cw > 0.0 && viewer_ch > 0.0 && viewer_cw.is_finite() && viewer_ch.is_finite()) {
            return (
                Default::default(),
                Vec::new(),
                PrepaintGuard::empty(Arc::clone(self), mirror_id),
            );
        }
        let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let session_cell = snapshot.session_cell_size();
        let (sx, sy) = resolve_kitty_paint_scale(viewer_cw, viewer_ch, session_cell, scale);

        let pane_left = f32::from(pane_bounds.left());
        let pane_top = f32::from(pane_bounds.top());
        let pane_right = f32::from(pane_bounds.right());
        let pane_bottom = f32::from(pane_bounds.bottom());
        let screen_lineage = snapshot.screen_lineage();

        let mut bands: [Vec<PaintedImage>; 3] = Default::default();
        let mut missing: Vec<MissingImage> = Vec::new();
        let mut missing_keys: HashSet<TextureKey> = HashSet::new();
        let mut reserved_keys: Vec<TextureKey> = Vec::new();
        let mut exact_textures: HashSet<TextureKey> = HashSet::new();
        let mut active_crops: Vec<(TextureKey, u32, SourceRect)> = Vec::new();

        {
            let mut mirrors = self.mirrors.lock().unwrap();
            let mut entry = mirrors.get_mut(&mirror_id);

            for placement in placements {
                let dest_w = if placement.pixel_width > 0 {
                    (placement.pixel_width as f32) * sx
                } else if placement.grid_cols > 0 {
                    (placement.grid_cols as f32) * viewer_cw
                } else {
                    continue;
                };
                let dest_h = if placement.pixel_height > 0 {
                    (placement.pixel_height as f32) * sy
                } else if placement.grid_rows > 0 {
                    (placement.grid_rows as f32) * viewer_ch
                } else {
                    continue;
                };
                if !(dest_w > 0.0 && dest_h > 0.0 && dest_w.is_finite() && dest_h.is_finite()) {
                    continue;
                }

                let dest_x = snap_device_pixel(
                    pane_left
                        + (placement.viewport_col as f32) * viewer_cw
                        + (placement.cell_offset_x as f32) * sx,
                    scale,
                );
                let dest_y = snap_device_pixel(
                    pane_top
                        + (placement.viewport_row as f32) * viewer_ch
                        + (placement.cell_offset_y as f32) * sy,
                    scale,
                );

                // Cull placements completely outside the pane.
                if dest_x + dest_w <= pane_left
                    || dest_x >= pane_right
                    || dest_y + dest_h <= pane_top
                    || dest_y >= pane_bottom
                {
                    continue;
                }

                let tex_key = (placement.image_id, placement.image_generation);
                let Some(cache) = entry.as_deref_mut() else {
                    if missing_keys.insert(tex_key) {
                        missing.push(MissingImage {
                            image_id: placement.image_id,
                            generation: placement.image_generation,
                            screen_lineage,
                        });
                    }
                    continue;
                };

                let selected = if let Some(tex) = cache.textures.get(&tex_key) {
                    if tex.source_width == 0 || tex.source_height == 0 {
                        continue;
                    }
                    exact_textures.insert(tex_key);
                    let has_explicit_crop = placement.source_width > 0
                        && placement.source_height > 0
                        && placement.source_x.saturating_add(placement.source_width)
                            <= tex.source_width
                        && placement.source_y.saturating_add(placement.source_height)
                            <= tex.source_height;
                    let crop = if has_explicit_crop {
                        let rect = (
                            placement.source_x,
                            placement.source_y,
                            placement.source_width,
                            placement.source_height,
                        );
                        active_crops.push((tex_key, placement.placement_id, rect));
                        rect
                    } else {
                        (0, 0, tex.source_width, tex.source_height)
                    };
                    let primary_image = Arc::clone(&tex.image);
                    let primary_w = tex.source_width;
                    let primary_h = tex.source_height;

                    // Attach this pane's prior successfully painted generation as
                    // an in-pass fallback in case `paint_image` fails on the new one.
                    let prev_gen = cache
                        .painted_by_pane
                        .get(&pane_key)
                        .and_then(|by_id| by_id.get(&(screen_lineage, placement.image_id)))
                        .and_then(|gens| {
                            gens.iter()
                                .copied()
                                .filter(|&generation| generation != placement.image_generation)
                                .max()
                        });
                    let fallback = prev_gen.and_then(|prev| {
                        let prev_tex = cache.textures.get(&(placement.image_id, prev))?;
                        if prev_tex.source_width == 0 || prev_tex.source_height == 0 {
                            return None;
                        }
                        let saved = prev_tex
                            .last_source_rects
                            .get(&placement.placement_id)
                            .copied();
                        let fb_crop = resolve_crop(
                            prev_tex.source_width,
                            prev_tex.source_height,
                            placement.source_x,
                            placement.source_y,
                            placement.source_width,
                            placement.source_height,
                            saved,
                        );
                        let fb_bounds = image_bounds_for_crop(
                            dest_x,
                            dest_y,
                            dest_w,
                            dest_h,
                            prev_tex.source_width,
                            prev_tex.source_height,
                            fb_crop,
                        );
                        Some(PaintedFallback {
                            image_generation: prev,
                            image_bounds: fb_bounds,
                            image: Arc::clone(&prev_tex.image),
                        })
                    });

                    Some((
                        placement.image_generation,
                        primary_w,
                        primary_h,
                        crop,
                        primary_image,
                        fallback,
                    ))
                } else {
                    if !cache.in_flight.contains_key(&tex_key)
                        && !cache.failed.contains(&tex_key)
                        && missing_keys.insert(tex_key)
                    {
                        missing.push(MissingImage {
                            image_id: placement.image_id,
                            generation: placement.image_generation,
                            screen_lineage,
                        });
                    }
                    // Fall back to the newest cached same-lineage texture for
                    // this image ID so replacements never flash an empty frame.
                    cache
                        .by_lineage_id
                        .get(&(screen_lineage, placement.image_id))
                        .copied()
                        .and_then(|fallback_gen| {
                            let fb_tex = cache.textures.get(&(placement.image_id, fallback_gen))?;
                            if fb_tex.source_width == 0 || fb_tex.source_height == 0 {
                                return None;
                            }
                            let saved = fb_tex
                                .last_source_rects
                                .get(&placement.placement_id)
                                .copied();
                            let fb_crop = resolve_crop(
                                fb_tex.source_width,
                                fb_tex.source_height,
                                placement.source_x,
                                placement.source_y,
                                placement.source_width,
                                placement.source_height,
                                saved,
                            );
                            Some((
                                fallback_gen,
                                fb_tex.source_width,
                                fb_tex.source_height,
                                fb_crop,
                                Arc::clone(&fb_tex.image),
                                None,
                            ))
                        })
                };

                let Some((chosen_gen, tex_w, tex_h, crop, image, fallback)) = selected else {
                    continue;
                };

                let primary_key = (placement.image_id, chosen_gen);
                *cache.pending_prepaints.entry(primary_key).or_insert(0) += 1;
                reserved_keys.push(primary_key);
                if let Some(fb) = &fallback {
                    let fb_key = (placement.image_id, fb.image_generation);
                    *cache.pending_prepaints.entry(fb_key).or_insert(0) += 1;
                    reserved_keys.push(fb_key);
                }

                let dest_bounds =
                    Bounds::new(point(px(dest_x), px(dest_y)), size(px(dest_w), px(dest_h)));
                let image_bounds =
                    image_bounds_for_crop(dest_x, dest_y, dest_w, dest_h, tex_w, tex_h, crop);

                bands[band_for_z(placement.z)].push(PaintedImage {
                    z: placement.z,
                    image_id: placement.image_id,
                    image_generation: chosen_gen,
                    placement_id: placement.placement_id,
                    screen_lineage,
                    dest_bounds,
                    image_bounds,
                    image,
                    fallback,
                    #[cfg(test)]
                    is_fallback: chosen_gen != placement.image_generation,
                });
            }

            // Rebuild crop history strictly for textures hit cleanly in this
            // frame so deleted or churned placement IDs never accumulate.
            if let Some(cache) = entry {
                for key in &exact_textures {
                    if let Some(tex) = cache.textures.get_mut(key) {
                        tex.last_source_rects.clear();
                    }
                }
                for (key, placement_id, rect) in active_crops {
                    if let Some(tex) = cache.textures.get_mut(&key) {
                        tex.last_source_rects.insert(placement_id, rect);
                    }
                }
            }
        }

        for band in &mut bands {
            band.sort_by_key(|item| (item.z, item.image_id, item.placement_id));
        }

        (
            bands,
            missing,
            PrepaintGuard {
                store: Arc::clone(self),
                mirror_id,
                keys: reserved_keys,
            },
        )
    }

    fn cancel_prepaint(&self, mirror_id: u64, keys: &[TextureKey]) {
        let (released, unpresented, invalidate_views) = {
            let mut mirrors = self.mirrors.lock().unwrap();
            let Some(entry) = mirrors.get_mut(&mirror_id) else {
                return;
            };
            entry.decrement_pending_prepaints(keys);
            let has_viewers = entry
                .viewers
                .as_ref()
                .is_some_and(|v| v.load(Ordering::Acquire) > 0);
            let hold_open = entry
                .sync_open
                .as_ref()
                .is_some_and(|s| s.load(Ordering::Acquire));
            if !has_viewers {
                let pruned = entry.drain_unreserved_textures(false);
                entry.collect_releases(pruned, false)
            } else {
                let pruned = entry.prune_stale_textures(hold_open);
                entry.collect_releases(pruned, hold_open)
            }
        };
        drop(unpresented);
        self.enqueue_release(mirror_id, released, invalidate_views);
        #[cfg(test)]
        self.notify_state_change();
    }

    /// Records successful `window.paint_image` draws for a `(window, pane)`,
    /// releases the frame's `PrepaintGuard` reservations atomically, and retires
    /// any superseded or deleted textures (while maintaining explicit release
    /// ownership even if the mirror dropped mid-frame).
    pub(crate) fn record_paint_results(
        &self,
        mirror_id: u64,
        pane_key: PaneKey,
        active_lineage: u64,
        outcomes: &[PaintOutcome],
        prepaint_guard: PrepaintGuard,
        cx: &App,
    ) {
        let reserved_keys = prepaint_guard.take_keys();
        let open_windows: HashSet<AnyWindowHandle> = cx.windows().into_iter().collect();
        let (mut released, unpresented, invalidate_views) = {
            let mut mirrors = self.mirrors.lock().unwrap();
            let Some(entry) = mirrors.get_mut(&mirror_id) else {
                // Mirror already dropped between prepaint and paint: explicitly
                // release every image that just uploaded to GPUI's atlas.
                let mut orphan_seen = HashSet::new();
                let orphans: Vec<ReleasedImage> = outcomes
                    .iter()
                    .filter(|o| o.ok && orphan_seen.insert((o.image_id, o.image_generation)))
                    .map(|o| ((o.image_id, o.image_generation), Arc::clone(&o.image)))
                    .collect();
                drop(mirrors);
                self.enqueue_release(mirror_id, orphans, false);
                return;
            };
            entry.decrement_pending_prepaints(&reserved_keys);
            entry
                .painted_by_pane
                .retain(|(win, _), _| *win == pane_key.0 || open_windows.contains(win));

            let mut succeeded: HashMap<LineageId, Vec<u64>> = HashMap::new();
            let mut failed_lineages: HashSet<LineageId> = HashSet::new();
            let mut orphan_uploaded: Vec<ReleasedImage> = Vec::new();
            let mut orphan_seen: HashSet<TextureKey> = HashSet::new();

            for outcome in outcomes {
                let lineage_id = (outcome.screen_lineage, outcome.image_id);
                let key = (outcome.image_id, outcome.image_generation);
                if outcome.ok {
                    if let Some(tex) = entry.textures.get_mut(&key) {
                        tex.ever_painted = true;
                        let gens = succeeded.entry(lineage_id).or_default();
                        if !gens.contains(&outcome.image_generation) {
                            gens.push(outcome.image_generation);
                        }
                    } else if orphan_seen.insert(key) {
                        orphan_uploaded.push((key, Arc::clone(&outcome.image)));
                    }
                } else {
                    failed_lineages.insert(lineage_id);
                }
            }

            let pane_pins = entry.painted_by_pane.entry(pane_key).or_default();
            pane_pins.retain(|&lineage_id, _| {
                lineage_id.0 != active_lineage || failed_lineages.contains(&lineage_id)
            });
            for (lineage_id, gens) in succeeded {
                let slot = pane_pins.entry(lineage_id).or_default();
                for generation in gens {
                    if !slot.contains(&generation) {
                        slot.push(generation);
                    }
                }
            }
            if pane_pins.is_empty() {
                entry.painted_by_pane.remove(&pane_key);
            }

            let has_viewers = entry
                .viewers
                .as_ref()
                .is_some_and(|v| v.load(Ordering::Acquire) > 0);
            let hold_open = entry
                .sync_open
                .as_ref()
                .is_some_and(|s| s.load(Ordering::Acquire));
            let (mut to_release, unpresented, inv) = if !has_viewers {
                let pruned = entry.drain_unreserved_textures(false);
                entry.collect_releases(pruned, false)
            } else {
                let pruned = entry.prune_stale_textures(hold_open);
                entry.collect_releases(pruned, hold_open)
            };
            let has_orphans = !orphan_uploaded.is_empty();
            to_release.extend(orphan_uploaded);
            (to_release, unpresented, inv || has_orphans)
        };
        drop(unpresented);
        if !released.is_empty() {
            // Deduplicate any key that appeared both in orphan and deferred paths.
            let mut seen = HashSet::with_capacity(released.len());
            released.retain(|(key, _)| seen.insert(*key));
            self.enqueue_release(mirror_id, released, invalidate_views);
        }
    }

    /// Removes all painted-generation pins held by a dropped `TerminalInteraction`
    /// pane and retires any superseded textures that only that pane was pinning.
    pub(crate) fn unregister_pane(&self, mirror_id: u64, pane_entity_id: EntityId) {
        let (released, unpresented, invalidate_views) = {
            let mut mirrors = self.mirrors.lock().unwrap();
            let Some(entry) = mirrors.get_mut(&mirror_id) else {
                return;
            };
            entry
                .painted_by_pane
                .retain(|(_, entity_id), _| *entity_id != pane_entity_id);
            let hold_open = entry
                .sync_open
                .as_ref()
                .is_some_and(|s| s.load(Ordering::Acquire));
            let pruned = entry.prune_stale_textures(hold_open);
            entry.collect_releases(pruned, hold_open)
        };
        drop(unpresented);
        self.enqueue_release(mirror_id, released, invalidate_views);
    }

    pub(crate) fn schedule_decode(
        self: &Arc<Self>,
        mirror: &Arc<TerminalMirror>,
        interaction: &Entity<TerminalInteraction>,
        missing: Vec<MissingImage>,
        cx: &mut App,
    ) {
        if missing.is_empty() || mirror.viewer_count() == 0 {
            return;
        }
        let mirror_id = mirror.mirror_id();
        let to_decode: Vec<MissingImage> = {
            let mut mirrors = self.mirrors.lock().unwrap();
            let entry = mirrors.entry(mirror_id).or_default();
            let mut selected = Vec::new();
            for item in missing {
                let key = (item.image_id, item.generation);
                if entry.textures.contains_key(&key)
                    || entry.in_flight.contains_key(&key)
                    || entry.failed.contains(&key)
                {
                    continue;
                }
                entry.in_flight.insert(key, item.screen_lineage);
                selected.push(item);
            }
            selected
        };
        if to_decode.is_empty() {
            return;
        }

        let store = Arc::clone(self);
        let weak_mirror = Arc::downgrade(mirror);
        let weak_interaction = interaction.downgrade();
        let mirror_for_bg = Arc::clone(mirror);
        #[cfg(test)]
        let decode_hook = self.decode_hook.lock().unwrap().clone();
        #[cfg(test)]
        let post_read_hook = self.post_read_hook.lock().unwrap().clone();
        let work = cx.background_spawn(async move {
            let decoded: Vec<DecodedBatchItem> = to_decode
                .into_iter()
                .map(|item| {
                    let key = (item.image_id, item.generation);
                    #[cfg(test)]
                    if let Some(hook) = &decode_hook {
                        hook(key);
                    }
                    let decoded = mirror_for_bg
                        .kitty_image_pixels_if_generation(item.image_id, item.generation)
                        .and_then(|pixels| {
                            let (w, h) = (pixels.width, pixels.height);
                            decode_kitty_pixels(pixels).map(|img| (w, h, img))
                        });
                    #[cfg(test)]
                    if let Some(hook) = &post_read_hook {
                        hook(key);
                    }
                    (key, item.screen_lineage, decoded)
                })
                .collect();
            let bg_live: HashSet<TextureKey> =
                mirror_for_bg.live_image_keys().into_iter().collect();
            (decoded, bg_live)
        });
        cx.spawn(async move |cx| {
            let (decoded_batch, bg_live) = work.await;
            let Some(mirror) = weak_mirror.upgrade() else {
                return;
            };
            // Check viewer_count first and never call a blocking actor method on
            // GPUI's foreground executor: read only already-published state.
            let has_viewers = mirror.viewer_count() > 0;
            let mut inserted_any = false;
            let mut inserted_for_frozen_hold = false;
            let (released, unpresented, invalidate_views) = {
                let mut mirrors = store.mirrors.lock().unwrap();
                if let Some(entry) = mirrors.get_mut(&mirror_id) {
                    if !has_viewers {
                        for (key, _, _) in decoded_batch {
                            entry.in_flight.remove(&key);
                        }
                        entry.live_keys.clear();
                        let pruned = entry.drain_unreserved_textures(false);
                        entry.collect_releases(pruned, false)
                    } else {
                        let hold_open = mirror.is_sync_open();
                        let published_snap = (entry.last_sync_seq == 0 || hold_open)
                            .then(|| mirror.published_viewport_snapshot());
                        for (key, screen_lineage, decoded) in decoded_batch {
                            entry.in_flight.remove(&key);
                            let in_published = published_snap.as_ref().is_some_and(|snap| {
                                snap.image_placements()
                                    .iter()
                                    .any(|p| (p.image_id, p.image_generation) == key)
                            });
                            let needed_by_frozen_hold = hold_open
                                && (entry.frozen_hold_keys.contains(&key) || in_published);
                            let still_live = bg_live.contains(&key)
                                && if entry.last_sync_seq > 0 {
                                    entry.live_keys.contains_key(&key)
                                        || entry.prepared_uncommitted.contains(&key)
                                } else {
                                    in_published
                                };
                            if !still_live && !(decoded.is_some() && needed_by_frozen_hold) {
                                continue;
                            }
                            match decoded {
                                Some((source_width, source_height, image)) => {
                                    if needed_by_frozen_hold {
                                        entry.frozen_hold_keys.insert(key);
                                        inserted_for_frozen_hold = true;
                                    }
                                    entry.insert_texture(
                                        key,
                                        CachedTexture {
                                            screen_lineage,
                                            source_width,
                                            source_height,
                                            ever_painted: false,
                                            last_source_rects: HashMap::new(),
                                            image,
                                        },
                                    );
                                    inserted_any = true;
                                }
                                None => {
                                    entry.failed.insert(key);
                                }
                            }
                        }
                        let pruned = entry.prune_stale_textures(hold_open);
                        entry.collect_releases(pruned, hold_open)
                    }
                } else {
                    (Vec::new(), Vec::new(), false)
                }
            };
            drop(unpresented);
            store.enqueue_release(mirror_id, released, invalidate_views);
            #[cfg(test)]
            store.notify_state_change();
            if inserted_any && has_viewers {
                // Held VT updates stay suppressed during DECSET 2026, except
                // when an exact texture needed by the frozen viewport finishes
                // decoding: notify every live view of this mirror so another
                // pane/window repaints even if the initiating pane closed.
                let should_repaint = inserted_for_frozen_hold || mirror.wake_viewers_now();
                if should_repaint {
                    cx.update(|cx| TerminalTextureCache::invalidate_mirror(mirror_id, cx));
                    let _ = weak_interaction.update(cx, |_, cx| cx.notify());
                }
            }
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn cached_image(&self, mirror_id: u64, key: TextureKey) -> Option<Arc<RenderImage>> {
        self.mirrors
            .lock()
            .unwrap()
            .get(&mirror_id)
            .and_then(|entry| entry.textures.get(&key).map(|c| Arc::clone(&c.image)))
    }

    #[cfg(test)]
    pub(crate) fn cached_count(&self, mirror_id: u64) -> usize {
        self.mirrors
            .lock()
            .unwrap()
            .get(&mirror_id)
            .map_or(0, |entry| entry.textures.len())
    }

    #[cfg(test)]
    pub(crate) fn crop_history_len(&self, mirror_id: u64, key: TextureKey) -> usize {
        self.mirrors
            .lock()
            .unwrap()
            .get(&mirror_id)
            .and_then(|entry| entry.textures.get(&key))
            .map_or(0, |tex| tex.last_source_rects.len())
    }

    #[cfg(test)]
    pub(crate) fn deferred_release_count(&self, mirror_id: u64) -> usize {
        self.mirrors
            .lock()
            .unwrap()
            .get(&mirror_id)
            .map_or(0, |entry| entry.deferred_release.len())
    }

    #[cfg(test)]
    pub(crate) fn released_count(&self) -> usize {
        self.released_count.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn atlas_drop_count(&self, key: TextureKey) -> usize {
        self.atlas_dropped_counts
            .lock()
            .unwrap()
            .get(&key)
            .copied()
            .unwrap_or(0)
    }
}

impl MirrorGraphicsObserver for TextureStore {
    fn on_graphics_prepare(
        &self,
        mirror_id: u64,
        visible_keys: &[LiveImageKey],
        viewers: &Arc<AtomicUsize>,
        sync_open: &Arc<AtomicBool>,
        fetch_pixels: &mut dyn FnMut(u32) -> Option<KittyImagePixels>,
    ) {
        if visible_keys.is_empty() || viewers.load(Ordering::Acquire) == 0 {
            return;
        }
        let to_decode_keys = {
            let mut mirrors = self.mirrors.lock().unwrap();
            let entry = mirrors.entry(mirror_id).or_default();
            if entry.viewers.is_none() {
                entry.viewers = Some(Arc::clone(viewers));
            }
            if entry.sync_open.is_none() {
                entry.sync_open = Some(Arc::clone(sync_open));
            }
            let mut missing = Vec::new();
            for k in visible_keys {
                let key = (k.image_id, k.generation);
                entry.prepared_uncommitted.insert(key);
                if !entry.textures.contains_key(&key)
                    && !entry.in_flight.contains_key(&key)
                    && !entry.failed.contains(&key)
                {
                    entry.in_flight.insert(key, k.screen_lineage);
                    missing.push(*k);
                }
            }
            missing
        };

        if to_decode_keys.is_empty() {
            return;
        }

        #[cfg(test)]
        let decode_hook = self.decode_hook.lock().unwrap().clone();
        let decoded_batch: Vec<DecodedBatchItem> = to_decode_keys
            .into_iter()
            .map(|k| {
                let key = (k.image_id, k.generation);
                #[cfg(test)]
                if let Some(hook) = &decode_hook {
                    hook(key);
                }
                let decoded = fetch_pixels(k.image_id).and_then(|pixels| {
                    let (w, h) = (pixels.width, pixels.height);
                    decode_kitty_pixels(pixels).map(|img| (w, h, img))
                });
                (key, k.screen_lineage, decoded)
            })
            .collect();

        let mut mirrors = self.mirrors.lock().unwrap();
        let Some(entry) = mirrors.get_mut(&mirror_id) else {
            return;
        };
        let has_viewers = viewers.load(Ordering::Acquire) > 0;
        for (key, screen_lineage, decoded) in decoded_batch {
            entry.in_flight.remove(&key);
            if !has_viewers {
                entry.prepared_uncommitted.remove(&key);
                continue;
            }
            match decoded {
                Some((source_width, source_height, image)) => {
                    entry.insert_texture(
                        key,
                        CachedTexture {
                            screen_lineage,
                            source_width,
                            source_height,
                            ever_painted: false,
                            last_source_rects: HashMap::new(),
                            image,
                        },
                    );
                }
                None => {
                    entry.failed.insert(key);
                }
            }
        }
    }

    #[cfg(test)]
    fn on_graphics_published_for_test(&self, mirror_id: u64) {
        let hook = self.after_publish_hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(mirror_id);
        }
    }

    fn on_graphics_commit(
        &self,
        mirror_id: u64,
        sync_seq: u64,
        live_keys: Vec<LiveImageKey>,
        frozen_keys: Vec<LiveImageKey>,
        render_held: bool,
        viewers: &Arc<AtomicUsize>,
        sync_open: &Arc<AtomicBool>,
    ) {
        let live_map: HashMap<TextureKey, u64> = live_keys
            .into_iter()
            .map(|k| ((k.image_id, k.generation), k.screen_lineage))
            .collect();
        let frozen_set: HashSet<TextureKey> = if render_held {
            frozen_keys
                .into_iter()
                .map(|k| (k.image_id, k.generation))
                .collect()
        } else {
            HashSet::new()
        };

        let (to_release, unpresented, invalidate_views) = {
            let mut mirrors = self.mirrors.lock().unwrap();
            let entry = mirrors.entry(mirror_id).or_default();
            if entry.viewers.is_none() {
                entry.viewers = Some(Arc::clone(viewers));
            }
            if entry.sync_open.is_none() {
                entry.sync_open = Some(Arc::clone(sync_open));
            }
            if sync_seq < entry.last_sync_seq {
                return;
            }
            entry.last_sync_seq = sync_seq;
            entry.prepared_uncommitted.clear();
            let has_viewers = viewers.load(Ordering::Acquire) > 0;
            let hold_open = render_held || sync_open.load(Ordering::Acquire);
            if !has_viewers {
                entry.live_keys.clear();
                let pruned = entry.drain_unreserved_textures(false);
                entry.collect_releases(pruned, false)
            } else {
                entry.live_keys = live_map;
                entry.frozen_hold_keys = frozen_set;
                entry.in_flight.retain(|key, _| {
                    entry.live_keys.contains_key(key) || entry.frozen_hold_keys.contains(key)
                });
                entry.failed.retain(|key| {
                    entry.live_keys.contains_key(key) || entry.frozen_hold_keys.contains(key)
                });
                let pruned = entry.prune_stale_textures(hold_open);
                entry.collect_releases(pruned, hold_open)
            }
        };

        drop(unpresented);
        self.enqueue_release(mirror_id, to_release, invalidate_views);
        #[cfg(test)]
        self.notify_state_change();
    }

    fn on_sync_ended(&self, mirror_id: u64) {
        let (released, unpresented, invalidate_views) = {
            let mut mirrors = self.mirrors.lock().unwrap();
            mirrors
                .get_mut(&mirror_id)
                .map(|entry| {
                    let has_viewers = entry
                        .viewers
                        .as_ref()
                        .is_some_and(|v| v.load(Ordering::Acquire) > 0);
                    let in_sync = entry
                        .sync_open
                        .as_ref()
                        .is_some_and(|s| s.load(Ordering::Acquire));
                    if has_viewers && in_sync {
                        (Vec::new(), Vec::new(), false)
                    } else {
                        entry.frozen_hold_keys.clear();
                        let pruned = entry.prune_stale_textures(false);
                        entry.collect_releases(pruned, false)
                    }
                })
                .unwrap_or_default()
        };
        drop(unpresented);
        self.enqueue_release(mirror_id, released, invalidate_views);
        #[cfg(test)]
        self.notify_state_change();
    }

    fn on_last_viewer_dropped(&self, mirror_id: u64, viewers: &Arc<AtomicUsize>) {
        let (released, unpresented, invalidate_views) = {
            let mut mirrors = self.mirrors.lock().unwrap();
            if viewers.load(Ordering::Acquire) > 0 {
                return;
            }
            mirrors
                .get_mut(&mirror_id)
                .map(|entry| {
                    entry.live_keys.clear();
                    let pruned = entry.drain_unreserved_textures(false);
                    entry.collect_releases(pruned, false)
                })
                .unwrap_or_default()
        };
        drop(unpresented);
        self.enqueue_release(mirror_id, released, invalidate_views);
        #[cfg(test)]
        self.notify_state_change();
    }

    fn on_mirror_dropped(&self, mirror_id: u64) {
        let (released, unpresented, _) = {
            let mut mirrors = self.mirrors.lock().unwrap();
            mirrors
                .remove(&mirror_id)
                .map(|mut entry| {
                    let pruned = entry.drain_unreserved_textures(true);
                    entry.collect_releases(pruned, false)
                })
                .unwrap_or_default()
        };
        drop(unpresented);
        if released.is_empty() {
            self.direct_painted_windows
                .lock()
                .unwrap()
                .remove(&mirror_id);
            #[cfg(test)]
            self.notify_state_change();
        } else {
            self.enqueue_release(mirror_id, released, true);
        }
    }
}

pub(crate) struct GraphicsInvalidations;

impl EventEmitter<u64> for GraphicsInvalidations {}

pub(crate) struct TerminalTextureCache {
    store: Arc<TextureStore>,
    invalidations: Entity<GraphicsInvalidations>,
    subscribed_viewports: Arc<Mutex<HashSet<EntityId>>>,
    _release_task: Task<()>,
}

impl Global for TerminalTextureCache {}

impl TerminalTextureCache {
    fn ensure(cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            return;
        }
        let (release_tx, mut release_rx) = mpsc::unbounded::<ReleaseRequest>();
        let direct_painted_windows: Arc<Mutex<HashMap<u64, HashSet<AnyWindowHandle>>>> =
            Arc::default();
        let store = Arc::new(TextureStore::new(
            release_tx,
            Arc::clone(&direct_painted_windows),
        ));
        let invalidations = cx.new(|_| GraphicsInvalidations);
        let subscribed_viewports: Arc<Mutex<HashSet<EntityId>>> = Arc::default();
        let invalidations_for_task = invalidations.clone();
        let direct_windows_for_task = Arc::clone(&direct_painted_windows);
        let weak_store = Arc::downgrade(&store);
        let release_task = cx.spawn(async move |cx| {
            while let Some(first_req) = release_rx.next().await {
                let mut per_mirror: HashMap<u64, (Vec<ReleasedImage>, bool)> = HashMap::new();
                let entry = per_mirror.entry(first_req.mirror_id).or_default();
                entry.0.extend(first_req.images);
                entry.1 |= first_req.invalidate_views;
                while let Ok(more) = release_rx.try_recv() {
                    let entry = per_mirror.entry(more.mirror_id).or_default();
                    entry.0.extend(more.images);
                    entry.1 |= more.invalidate_views;
                }
                let (invalidate_mirrors, batch) = match weak_store.upgrade() {
                    Some(store) => store.filter_releasable_batches(per_mirror),
                    None => {
                        let mut mirror_ids = Vec::with_capacity(per_mirror.len());
                        let mut batch = Vec::new();
                        for (mirror_id, (images, inv)) in per_mirror {
                            if !images.is_empty() {
                                if inv {
                                    mirror_ids.push(mirror_id);
                                }
                                batch.extend(images);
                            }
                        }
                        (mirror_ids, batch)
                    }
                };
                if batch.is_empty() {
                    continue;
                }
                #[cfg(test)]
                let dropped_keys: Vec<TextureKey> = batch.iter().map(|(k, _)| *k).collect();
                let render_images: Vec<Arc<RenderImage>> =
                    batch.into_iter().map(|(_, img)| img).collect();
                #[cfg(test)]
                let batch_len = render_images.len();
                if !invalidate_mirrors.is_empty() {
                    cx.update(|cx| {
                        for &mirror_id in &invalidate_mirrors {
                            invalidations_for_task.update(cx, |_, cx| cx.emit(mirror_id));
                        }
                    });
                }
                cx.update(|cx| {
                    if !invalidate_mirrors.is_empty() {
                        let direct_windows: HashSet<AnyWindowHandle> = {
                            let mut map = direct_windows_for_task.lock().unwrap();
                            let mut handles = HashSet::new();
                            for &mirror_id in &invalidate_mirrors {
                                if let Some(windows) = map.remove(&mirror_id) {
                                    handles.extend(windows);
                                }
                            }
                            handles
                        };
                        for handle in direct_windows {
                            let _ = handle.update(cx, |_, window, _| window.refresh());
                        }
                    }
                    crate::surfaces::files::image::release_render_images(render_images, None, cx);
                    #[cfg(test)]
                    for &(image_id, generation) in &dropped_keys {
                        record_lifecycle_event(
                            LifecycleEvent::AtlasDropped {
                                image_id,
                                generation,
                            },
                            cx,
                        );
                    }
                });
                #[cfg(test)]
                if let Some(store) = weak_store.upgrade() {
                    {
                        let mut counts = store.atlas_dropped_counts.lock().unwrap();
                        for key in dropped_keys {
                            *counts.entry(key).or_insert(0) += 1;
                        }
                    }
                    store.released_count.fetch_add(batch_len, Ordering::AcqRel);
                    store.notify_state_change();
                }
            }
        });
        cx.set_global(Self {
            store,
            invalidations,
            subscribed_viewports,
            _release_task: release_task,
        });
    }

    pub(crate) fn store(cx: &mut App) -> Arc<TextureStore> {
        Self::ensure(cx);
        Arc::clone(&cx.global::<Self>().store)
    }

    pub(crate) fn invalidations(cx: &mut App) -> Entity<GraphicsInvalidations> {
        Self::ensure(cx);
        cx.global::<Self>().invalidations.clone()
    }

    pub(crate) fn invalidate_mirror(mirror_id: u64, cx: &mut App) {
        let Some(cache) = cx.try_global::<Self>() else {
            return;
        };
        let invalidations = cache.invalidations.clone();
        let direct_windows: HashSet<AnyWindowHandle> = cache
            .store
            .direct_painted_windows
            .lock()
            .unwrap()
            .get(&mirror_id)
            .cloned()
            .unwrap_or_default();
        invalidations.update(cx, |_, cx| cx.emit(mirror_id));
        for handle in direct_windows {
            let _ = handle.update(cx, |_, window, _| window.refresh());
        }
    }

    pub(crate) fn register_viewport(viewport_id: EntityId, cx: &mut App) {
        Self::ensure(cx);
        cx.global::<Self>()
            .subscribed_viewports
            .lock()
            .unwrap()
            .insert(viewport_id);
    }

    pub(crate) fn unregister_viewport(viewport_id: EntityId, cx: &mut App) {
        if let Some(cache) = cx.try_global::<Self>() {
            cache
                .subscribed_viewports
                .lock()
                .unwrap()
                .remove(&viewport_id);
        }
    }

    pub(crate) fn record_paint_window(
        mirror_id: u64,
        window: &Window,
        painted_images: bool,
        cx: &App,
    ) {
        let Some(cache) = cx.try_global::<Self>() else {
            return;
        };
        if cache
            .subscribed_viewports
            .lock()
            .unwrap()
            .contains(&window.current_view())
        {
            return;
        }
        let handle = window.window_handle();
        let mut map = cache.store.direct_painted_windows.lock().unwrap();
        if painted_images {
            map.entry(mirror_id).or_default().insert(handle);
        } else if let Some(windows) = map.get_mut(&mirror_id) {
            windows.remove(&handle);
            if windows.is_empty() {
                map.remove(&mirror_id);
            }
        }
    }

    pub(crate) fn observer(cx: &mut App) -> Arc<dyn MirrorGraphicsObserver> {
        Self::store(cx)
    }

    pub(crate) fn attach_mirror(mirror: &TerminalMirror, cx: &mut App) -> Arc<TextureStore> {
        let store = Self::store(cx);
        let observer: Arc<dyn MirrorGraphicsObserver> = store.clone();
        mirror.set_graphics_observer(Some(observer));
        store
    }
}

pub(crate) fn band_for_z(z: i32) -> usize {
    if z < Z_BELOW_CELL_BG {
        0
    } else if z < 0 {
        1
    } else {
        2
    }
}

pub(crate) fn decode_kitty_pixels(pixels: KittyImagePixels) -> Option<Arc<RenderImage>> {
    if pixels.width == 0 || pixels.height == 0 {
        return None;
    }
    let expected_pixels = usize::try_from(pixels.width)
        .ok()?
        .checked_mul(usize::try_from(pixels.height).ok()?)?;
    let rgba_bytes = match pixels.format {
        KittyImageFormat::Rgba => {
            if pixels.data.len() != expected_pixels.checked_mul(4)? {
                return None;
            }
            pixels.data
        }
        KittyImageFormat::Rgb => {
            if pixels.data.len() != expected_pixels.checked_mul(3)? {
                return None;
            }
            let mut out = Vec::with_capacity(expected_pixels.checked_mul(4)?);
            for chunk in pixels.data.as_chunks::<3>().0 {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        KittyImageFormat::Gray => {
            if pixels.data.len() != expected_pixels {
                return None;
            }
            let mut out = Vec::with_capacity(expected_pixels.checked_mul(4)?);
            for &g in &pixels.data {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        KittyImageFormat::GrayAlpha => {
            if pixels.data.len() != expected_pixels.checked_mul(2)? {
                return None;
            }
            let mut out = Vec::with_capacity(expected_pixels.checked_mul(4)?);
            for chunk in pixels.data.as_chunks::<2>().0 {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
    };
    let rgba = image::RgbaImage::from_raw(pixels.width, pixels.height, rgba_bytes)?;
    let clamped = crate::surfaces::files::image::clamp_frame_to_texture_limit(rgba);
    Some(crate::surfaces::files::image::rgba_to_render_image(clamped))
}

pub(crate) fn paint_band(
    band_index: usize,
    band: &[PaintedImage],
    pane_bounds: Bounds<Pixels>,
    window: &mut Window,
    #[cfg(test)] store: &TextureStore,
    #[cfg(test)] cx: &mut App,
    outcomes: &mut Vec<PaintOutcome>,
) {
    let _ = band_index;
    if band.is_empty() {
        return;
    }
    #[cfg(test)]
    let mut trace_events: Vec<PaintEvent> = Vec::new();
    #[cfg(test)]
    let mut lifecycle_events: Vec<LifecycleEvent> = Vec::new();
    #[cfg(test)]
    let win_handle = window.window_handle();

    let try_paint = |window: &mut Window,
                     image_id: u32,
                     image_generation: u64,
                     dest_bounds: Bounds<Pixels>,
                     image_bounds: Bounds<Pixels>,
                     image: &Arc<RenderImage>|
     -> bool {
        #[cfg(test)]
        let injected_err = store.should_fail_paint((image_id, image_generation));
        #[cfg(not(test))]
        let injected_err = false;
        let _ = (image_id, image_generation);
        if injected_err {
            false
        } else {
            window
                .paint_image(
                    dest_bounds,
                    image_bounds,
                    Corners::default(),
                    Arc::clone(image),
                    0,
                    false,
                )
                .is_ok()
        }
    };

    window.with_content_mask(
        Some(ContentMask {
            bounds: pane_bounds,
        }),
        |window| {
            for item in band {
                let (drawn_gen, drawn_bounds, drawn_image, ok, used_in_pass_fallback) = if try_paint(
                    window,
                    item.image_id,
                    item.image_generation,
                    item.dest_bounds,
                    item.image_bounds,
                    &item.image,
                ) {
                    (
                        item.image_generation,
                        item.image_bounds,
                        Arc::clone(&item.image),
                        true,
                        false,
                    )
                } else if let Some(fb) = &item.fallback {
                    // Draw the prior successfully painted generation in this same
                    // paint pass so a failed replacement draw never blanks the pane.
                    let fb_ok = try_paint(
                        window,
                        item.image_id,
                        fb.image_generation,
                        item.dest_bounds,
                        fb.image_bounds,
                        &fb.image,
                    );
                    if fb_ok {
                        (
                            fb.image_generation,
                            fb.image_bounds,
                            Arc::clone(&fb.image),
                            true,
                            true,
                        )
                    } else {
                        (
                            item.image_generation,
                            item.image_bounds,
                            Arc::clone(&item.image),
                            false,
                            false,
                        )
                    }
                } else {
                    (
                        item.image_generation,
                        item.image_bounds,
                        Arc::clone(&item.image),
                        false,
                        false,
                    )
                };

                outcomes.push(PaintOutcome {
                    image_id: item.image_id,
                    image_generation: drawn_gen,
                    screen_lineage: item.screen_lineage,
                    image: drawn_image,
                    ok,
                });
                #[cfg(test)]
                if ok {
                    trace_events.push(PaintEvent::Image {
                        window: win_handle,
                        band: band_index,
                        z: item.z,
                        image_id: item.image_id,
                        generation: drawn_gen,
                        placement_id: item.placement_id,
                        dest_bounds: item.dest_bounds,
                        image_bounds: drawn_bounds,
                        is_fallback: item.is_fallback || used_in_pass_fallback,
                    });
                    lifecycle_events.push(LifecycleEvent::Painted {
                        window: win_handle,
                        image_id: item.image_id,
                        generation: drawn_gen,
                    });
                }
                let _ = (drawn_bounds, used_in_pass_fallback);
            }
        },
    );

    #[cfg(test)]
    {
        for ev in trace_events {
            record_paint_event(ev, cx);
        }
        for ev in lifecycle_events {
            record_lifecycle_event(ev, cx);
        }
    }
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PaintEvent {
    PaneBackground,
    CellBackgrounds,
    Selections,
    Text,
    CursorOrIme,
    Image {
        window: AnyWindowHandle,
        band: usize,
        z: i32,
        image_id: u32,
        generation: u64,
        placement_id: u32,
        dest_bounds: Bounds<Pixels>,
        image_bounds: Bounds<Pixels>,
        is_fallback: bool,
    },
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LifecycleEvent {
    Painted {
        window: AnyWindowHandle,
        image_id: u32,
        generation: u64,
    },
    AtlasDropped {
        image_id: u32,
        generation: u64,
    },
}

#[cfg(test)]
#[derive(Default)]
struct PaintTrace(Vec<PaintEvent>);

#[cfg(test)]
impl Global for PaintTrace {}

#[cfg(test)]
#[derive(Default)]
struct LifecycleTrace(Vec<LifecycleEvent>);

#[cfg(test)]
impl Global for LifecycleTrace {}

#[cfg(test)]
pub(crate) fn enable_paint_trace(cx: &mut App) {
    cx.set_global(PaintTrace::default());
    cx.set_global(LifecycleTrace::default());
}

#[cfg(test)]
pub(crate) fn take_paint_trace(cx: &mut App) -> Vec<PaintEvent> {
    if cx.has_global::<PaintTrace>() {
        std::mem::take(&mut cx.global_mut::<PaintTrace>().0)
    } else {
        Vec::new()
    }
}

#[cfg(test)]
pub(crate) fn take_lifecycle_trace(cx: &mut App) -> Vec<LifecycleEvent> {
    if cx.has_global::<LifecycleTrace>() {
        std::mem::take(&mut cx.global_mut::<LifecycleTrace>().0)
    } else {
        Vec::new()
    }
}

#[cfg(test)]
pub(crate) fn record_paint_event(event: PaintEvent, cx: &mut App) {
    if cx.has_global::<PaintTrace>() {
        let trace = &mut cx.global_mut::<PaintTrace>().0;
        if event == PaintEvent::PaneBackground {
            trace.clear();
        }
        trace.push(event);
    }
}

#[cfg(test)]
pub(crate) fn record_lifecycle_event(event: LifecycleEvent, cx: &mut App) {
    if cx.has_global::<LifecycleTrace>() {
        cx.global_mut::<LifecycleTrace>().0.push(event);
    }
}

fn resolve_kitty_paint_scale(
    viewer_cw: f32,
    viewer_ch: f32,
    session_cell: CellSize,
    scale: f32,
) -> (f32, f32) {
    let (viewer_dev_cw, viewer_dev_ch) = device_cell_size(viewer_cw, viewer_ch, scale);
    if session_cell.width > 0 && session_cell.height > 0 {
        (
            if session_cell.width == viewer_dev_cw {
                1.0 / scale
            } else {
                viewer_cw / f32::from(session_cell.width)
            },
            if session_cell.height == viewer_dev_ch {
                1.0 / scale
            } else {
                viewer_ch / f32::from(session_cell.height)
            },
        )
    } else {
        (1.0 / scale, 1.0 / scale)
    }
}

fn snap_device_pixel(logical: f32, scale: f32) -> f32 {
    (logical * scale).round() / scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_kitty_scale_and_origin_preserve_device_pixels_at_fractional_dpi() {
        let scale = 1.75_f32;
        let viewer_cw = 10.8_f32;
        let viewer_ch = 21.0_f32;
        let (dev_w, dev_h) = device_cell_size(viewer_cw, viewer_ch, scale);
        let (sx, sy) = resolve_kitty_paint_scale(
            viewer_cw,
            viewer_ch,
            CellSize {
                width: dev_w,
                height: dev_h,
            },
            scale,
        );
        assert!((144.0 * sx * scale - 144.0).abs() < 1e-4);
        assert!((100.0 * sy * scale - 100.0).abs() < 1e-4);
        let snapped_x = snap_device_pixel(12.37, scale);
        assert!(((snapped_x * scale) - (snapped_x * scale).round()).abs() < 1e-5);
    }

    #[test]
    fn band_for_z_partitions_three_kitty_layers() {
        assert_eq!(band_for_z(i32::MIN), 0);
        assert_eq!(band_for_z(Z_BELOW_CELL_BG - 1), 0);
        assert_eq!(band_for_z(Z_BELOW_CELL_BG), 1);
        assert_eq!(band_for_z(-1), 1);
        assert_eq!(band_for_z(0), 2);
        assert_eq!(band_for_z(i32::MAX), 2);
    }

    #[test]
    fn decode_kitty_pixels_handles_all_formats_clamping_and_invalid_lengths() {
        let rgba = decode_kitty_pixels(KittyImagePixels {
            width: 2,
            height: 1,
            format: KittyImageFormat::Rgba,
            data: vec![10, 20, 30, 255, 40, 50, 60, 128],
        })
        .expect("rgba decode");
        assert_eq!(
            rgba.size(0),
            gpui::size(gpui::DevicePixels(2), gpui::DevicePixels(1))
        );
        assert_eq!(
            rgba.as_bytes(0),
            Some(&[30u8, 20, 10, 255, 60, 50, 40, 128][..]),
            "RGBA input must swizzle into exact BGRA bytes"
        );

        // Odd multi-row image exercises SIMD + scalar tail paths identically.
        let mut odd_rgba = Vec::with_capacity(17 * 13 * 4);
        let mut odd_expected_bgra = Vec::with_capacity(17 * 13 * 4);
        for i in 0..(17 * 13) {
            let r = (i % 251) as u8;
            let g = ((i * 3) % 251) as u8;
            let b = ((i * 7) % 251) as u8;
            let a = ((i * 11) % 256) as u8;
            odd_rgba.extend_from_slice(&[r, g, b, a]);
            odd_expected_bgra.extend_from_slice(&[b, g, r, a]);
        }
        let odd = decode_kitty_pixels(KittyImagePixels {
            width: 17,
            height: 13,
            format: KittyImageFormat::Rgba,
            data: odd_rgba,
        })
        .expect("odd rgba decode");
        assert_eq!(odd.as_bytes(0), Some(odd_expected_bgra.as_slice()));

        let rgb = decode_kitty_pixels(KittyImagePixels {
            width: 1,
            height: 1,
            format: KittyImageFormat::Rgb,
            data: vec![10, 20, 30],
        })
        .expect("rgb decode");
        assert_eq!(
            rgb.size(0),
            gpui::size(gpui::DevicePixels(1), gpui::DevicePixels(1))
        );

        assert!(decode_kitty_pixels(KittyImagePixels {
            width: 2,
            height: 2,
            format: KittyImageFormat::Gray,
            data: vec![1, 2, 3, 4],
        })
        .is_some());
        assert!(decode_kitty_pixels(KittyImagePixels {
            width: 2,
            height: 1,
            format: KittyImageFormat::GrayAlpha,
            data: vec![10, 255, 20, 128],
        })
        .is_some());

        let wide = decode_kitty_pixels(KittyImagePixels {
            width: 9000,
            height: 2,
            format: KittyImageFormat::Rgba,
            data: vec![0xAA; 9000 * 2 * 4],
        })
        .expect("oversized wide image must clamp cleanly");
        assert!(wide.size(0).width.0 <= 8192 && wide.size(0).height.0 >= 1);

        assert!(decode_kitty_pixels(KittyImagePixels {
            width: 0,
            height: 1,
            format: KittyImageFormat::Rgba,
            data: Vec::new(),
        })
        .is_none());
        assert!(decode_kitty_pixels(KittyImagePixels {
            width: 2,
            height: 2,
            format: KittyImageFormat::Rgba,
            data: vec![0; 8],
        })
        .is_none());
    }
}
