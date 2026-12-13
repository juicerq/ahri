use std::path::PathBuf;

use smithay_client_toolkit::reexports::client::protocol::wl_shm;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::LayerSurface;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use smithay_client_toolkit::reexports::calloop::channel::Sender;
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;
use smithay_client_toolkit::seat::keyboard::Keysym;
use tiny_skia::{FillRule, PathBuilder, Pixmap, PixmapMut, Rect, Stroke, Transform};

use crate::media::{self, Event, FPS, FramePool, PlayRequest, Proc, Quality, Settings, Source, WAVE_BUCKETS};
use crate::text::{self, Canvas, Weight};
use crate::{Msg, draw, record};

mod widgets;
use widgets::*;

pub const ZOOM: f32 = 1.3;
const MARGIN: f32 = 24.0;
const HEADER: f32 = 40.0;
const PAD: f32 = 12.0;
const GAP: f32 = 12.0;
const COL_W: f32 = 190.0;
const CARD_H: f32 = 56.0;
const CARD_GAP: f32 = 8.0;
const ROW_H: f32 = 28.0;
const ROW_GAP: f32 = 2.0;
const BTN_H: f32 = 36.0;
const SECTION: f32 = 22.0;
const BAR_GAP: f32 = 12.0;
const BAR_H: f32 = 16.0;
const LABELS_H: f32 = 18.0;
const TRIM_H: f32 = BAR_GAP + BAR_H + LABELS_H;
const MAX_VW: f32 = 520.0;
const MAX_VH: f32 = 340.0;
const MIN_VW: f32 = 320.0;
const MAX_UPSCALE: f32 = 2.0;
const MIN_CLIP: f32 = 0.5;
const SIZE_LIMIT: u64 = 15_000_000;
const DEFAULT_FPS: u32 = 30;
const SEG_GAP: f32 = 4.0;
const GRAB: f32 = 8.0;
const VIDEO_RADIUS: f32 = 8.0;
const TRACK_NAMES: [&str; 2] = ["Sistema", "Microfone"];
const TRACK_KEYS: [&str; 2] = ["1", "2"];

const PANEL: [u8; 4] = [0x1b, 0x1d, 0x22, 255];
const BORDER: [u8; 4] = [0x2b, 0x2e, 0x35, 255];
const CARD: [u8; 4] = [0x25, 0x28, 0x2f, 255];
const SELECTED: [u8; 4] = [0x3a, 0x3f, 0x4c, 255];
const SCREEN: [u8; 4] = [0x0b, 0x0c, 0x0f, 255];
const TEXT: [u8; 4] = [0xe6, 0xe7, 0xea, 255];
const TEXT_DIM: [u8; 4] = [0x9a, 0x9e, 0xa8, 255];
const MUTED: [u8; 4] = [0x8a, 0x8e, 0x98, 255];
const SOFT: [u8; 4] = [0xc9, 0xcb, 0xd1, 255];
const YELLOW: [u8; 4] = [0xf5, 0xc5, 0x18, 255];
const INK: [u8; 4] = [0x14, 0x15, 0x18, 255];
const KNOB_OFF: [u8; 4] = [0x7d, 0x81, 0x8b, 255];
const SWITCH_OFF: [u8; 4] = [0x3a, 0x3d, 0x46, 255];
const WAVE_ON: [u8; 4] = [0xaa, 0xb0, 0xbd, 255];
const WAVE_OFF: [u8; 4] = [0x5c, 0x60, 0x6a, 255];
const RAIL: [u8; 4] = [0x2c, 0x2f, 0x37, 255];
const RANGE: [u8; 4] = [0x5a, 0x5f, 0x6b, 255];
const CARD_HOVER: [u8; 4] = [0x2c, 0x30, 0x38, 255];
const SEG_HOVER: [u8; 4] = [0x30, 0x34, 0x3d, 255];
const YELLOW_HOVER: [u8; 4] = [0xff, 0xd3, 0x3d, 255];
const DANGER_HOVER: [u8; 4] = [0x3d, 0x25, 0x27, 255];
const DANGER_TEXT: [u8; 4] = [0xff, 0x9a, 0x9a, 255];
const KEEP_EXPORTS: usize = 3;
const HELD_STEP: std::time::Duration = std::time::Duration::from_millis(120);

#[derive(Debug, Clone, Copy, PartialEq)]
struct R {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl R {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    fn right(&self) -> f32 {
        self.x + self.w
    }
    fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }
    fn grow(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x - dx, self.y - dy, self.w + dx * 2.0, self.h + dy * 2.0)
    }
    fn scaled(&self, s: f32) -> Option<Rect> {
        Rect::from_xywh(self.x * s, self.y * s, self.w * s, self.h * s)
    }
}

#[derive(Debug, Clone, Copy)]
struct Layout {
    size: (u32, u32),
    panel: R,
    video_box: R,
    video: R,
    bar: R,
    col: R,
    cards: [R; 2],
    quality_label: f32,
    rows: [R; 3],
    fps_label: f32,
    fps: [R; 3],
    button: R,
}

impl Layout {
    fn new(src: (u32, u32)) -> Self {
        let (sw, sh) = (src.0.max(1) as f32, src.1.max(1) as f32);
        let k = (MAX_VW / sw).min(MAX_VH / sh).min(MAX_UPSCALE);
        let (dw, dh) = ((sw * k).round().max(2.0), (sh * k).round().max(2.0));
        let col_h = SECTION
            + 2.0 * (CARD_H + CARD_GAP)
            + SECTION
            + 3.0 * ROW_H
            + 2.0 * ROW_GAP
            + CARD_GAP
            + SECTION
            + ROW_H
            + GAP
            + BTN_H;
        let box_w = dw.max(MIN_VW);
        let box_h = dh.max(col_h - TRIM_H);
        let body_h = box_h + TRIM_H;
        let pw = PAD + box_w + GAP + COL_W + PAD;
        let ph = HEADER + PAD + body_h + PAD;
        let panel = R::new(MARGIN, MARGIN, pw, ph);
        let video_box = R::new(panel.x + PAD, panel.y + HEADER + PAD, box_w, box_h);
        let video = R::new(
            video_box.x + ((box_w - dw) / 2.0).floor(),
            video_box.y + ((box_h - dh) / 2.0).floor(),
            dw,
            dh,
        );
        let bar = R::new(video_box.x, video_box.bottom() + BAR_GAP, box_w, BAR_H);
        let col = R::new(video_box.right() + GAP, video_box.y, COL_W, body_h);
        let card = |i: f32| R::new(col.x, col.y + SECTION + i * (CARD_H + CARD_GAP), COL_W, CARD_H);
        let cards = [card(0.0), card(1.0)];
        let quality_label = cards[1].bottom() + CARD_GAP;
        let row = |i: f32| R::new(col.x, quality_label + SECTION + i * (ROW_H + ROW_GAP), COL_W, ROW_H);
        let rows = [row(0.0), row(1.0), row(2.0)];
        let fps_label = rows[2].bottom() + CARD_GAP;
        let seg_w = (COL_W - 2.0 * SEG_GAP) / 3.0;
        let seg = |i: f32| R::new(col.x + i * (seg_w + SEG_GAP), fps_label + SECTION, seg_w, ROW_H);
        let fps = [seg(0.0), seg(1.0), seg(2.0)];
        let button = R::new(col.x, col.bottom() - BTN_H, COL_W, BTN_H);
        Self {
            size: ((pw + MARGIN * 2.0) as u32, (ph + MARGIN * 2.0) as u32),
            panel,
            video_box,
            video,
            bar,
            col,
            cards,
            quality_label,
            rows,
            fps_label,
            fps,
            button,
        }
    }
}

struct Track {
    on: bool,
    peaks: Option<Vec<f32>>,
    missing: bool,
}

struct Player {
    id: u64,
    proc: Proc,
    still: bool,
    audio: bool,
}

struct Export {
    id: u64,
    key: Settings,
    proc: Option<Proc>,
    path: PathBuf,
    progress: f32,
    size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    From,
    To,
    Seek,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Grip {
    kind: Drag,
    resume: bool,
    offset: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    Card(usize),
    Quality(usize),
    Fps(usize),
    Copy,
    Discard,
}

pub enum Outcome {
    Nothing,
    Redraw,
    Close,
    Copied(PathBuf),
    Failed(&'static str, String),
}

pub struct Review {
    id: u64,
    scale: f32,
    px: (u32, u32),
    lay: Layout,
    video_px: (usize, usize, usize, usize),
    base: Pixmap,
    chrome: Pixmap,
    base_dirty: bool,
    version: u64,
    committed: u64,
    corners: Vec<u8>,
    source: Source,
    src_size: (u32, u32),
    tracks: Vec<Track>,
    quality: Quality,
    quality_auto: bool,
    fps: u32,
    from: f32,
    to: f32,
    playing: bool,
    pos: f32,
    frames: u32,
    hold_end: bool,
    player: Option<Player>,
    still_wanted: Option<f32>,
    frame: Option<Vec<u8>>,
    pool: FramePool,
    export: Option<Export>,
    copying: bool,
    failed: bool,
    started: bool,
    drag: Option<Grip>,
    hover: Option<Target>,
    silent: bool,
    resume_on_release: bool,
    last_step: Option<std::time::Instant>,
    focused: bool,
    done: Vec<Export>,
    tx: Sender<Msg>,
}

impl Review {
    pub fn new(scale: f32, raw: PathBuf, src_size: (u32, u32), duration: f32, tx: Sender<Msg>) -> Result<Self, String> {
        let scale = scale * ZOOM;
        let lay = Layout::new(src_size);
        let px = (
            (lay.size.0 as f32 * scale).round() as u32,
            (lay.size.1 as f32 * scale).round() as u32,
        );
        let base = Pixmap::new(px.0, px.1).ok_or_else(|| format!("panel {px:?}"))?;
        let chrome = chrome(&lay, scale, px)?;
        let bytes = raw.metadata().map(|m| m.len()).unwrap_or(0);
        let v = lay.video;
        let video_px = (
            (v.x * scale).round() as usize,
            (v.y * scale).round() as usize,
            ((v.w * scale).round() as usize).max(2),
            ((v.h * scale).round() as usize).max(2),
        );
        let corners = corner_coverage(VIDEO_RADIUS * scale);

        let mut review = Self {
            id: media::next_id(),
            scale,
            px,
            lay,
            video_px,
            base,
            chrome,
            base_dirty: true,
            version: 0,
            committed: 0,
            corners,
            source: Source {
                path: raw,
                duration: duration.max(MIN_CLIP),
                bytes,
                fps: media::RECORD_FPS as f32,
                width: src_size.0,
                calibration: 1.0,
            },
            src_size,
            tracks: (0..TRACK_NAMES.len())
                .map(|_| Track {
                    on: false,
                    peaks: None,
                    missing: false,
                })
                .collect(),
            quality: Quality::Original,
            quality_auto: true,
            fps: DEFAULT_FPS,
            from: 0.0,
            to: duration.max(MIN_CLIP),
            playing: false,
            pos: 0.0,
            frames: 0,
            hold_end: false,
            player: None,
            still_wanted: None,
            frame: None,
            pool: FramePool::default(),
            export: None,
            copying: false,
            failed: false,
            started: false,
            drag: None,
            hover: None,
            silent: false,
            resume_on_release: false,
            last_step: None,
            focused: true,
            done: Vec::new(),
            tx,
        };
        review.auto_quality();
        media::probe(&review.source.path, review.id, review.tx.clone());
        review.start_player(0.0);
        Ok(review)
    }

    pub fn input_rect(&self) -> (i32, i32, i32, i32) {
        let p = self.lay.panel;
        (
            (p.x * ZOOM).round() as i32,
            (p.y * ZOOM).round() as i32,
            (p.w * ZOOM).round() as i32,
            (p.h * ZOOM).round() as i32,
        )
    }

    fn settings(&self, quality: Quality) -> Settings {
        Settings {
            tracks: self.tracks.iter().map(|t| t.on && !t.missing).collect(),
            quality,
            fps: self.fps,
            from: self.from,
            to: self.to,
        }
    }

    fn auto_quality(&mut self) {
        if !self.quality_auto {
            return;
        }
        self.quality = Quality::ALL
            .into_iter()
            .find(|&q| self.source.estimate(&self.settings(q)) <= SIZE_LIMIT)
            .unwrap_or(Quality::Minimal);
    }

    fn key_for(&self, quality: Quality) -> Settings {
        let mut s = self.settings(quality);
        if !self.source.trimmed(s.from, s.to) {
            s.from = 0.0;
            s.to = f32::MAX;
        }
        if !self.source.reduces_fps(s.fps) {
            s.fps = u32::MAX;
        }
        s
    }

    fn export_key(&self) -> Settings {
        self.key_for(self.quality)
    }

    fn exact(&self, quality: Quality) -> Option<u64> {
        let key = self.key_for(quality);
        self.export
            .iter()
            .chain(&self.done)
            .find(|e| e.key == key)
            .and_then(|e| e.size)
    }

    fn ensure_export(&mut self) {
        self.auto_quality();
        let key = self.export_key();
        if self.export.as_ref().is_some_and(|e| e.key == key) {
            return;
        }
        self.cancel_export();
        if let Some(i) = self.done.iter().position(|e| e.key == key) {
            self.export = Some(self.done.remove(i));
            self.base_dirty = true;
            return;
        }
        let id = media::next_id();
        let path = record::export_path(&self.source.path, id);
        let settings = self.settings(self.quality);
        let proc = match media::export(&self.source, &settings, &path, id, self.tx.clone()) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("ahri: export: {e}");
                return;
            }
        };
        self.export = Some(Export {
            id,
            key,
            proc: Some(proc),
            path,
            progress: 0.0,
            size: None,
        });
        self.base_dirty = true;
    }

    fn cancel_export(&mut self) {
        let Some(e) = self.export.take() else { return };
        if e.size.is_some() {
            self.done.push(e);
            if self.done.len() > KEEP_EXPORTS {
                let old = self.done.remove(0);
                let _ = std::fs::remove_file(&old.path);
            }
            return;
        }
        if let Some(p) = &e.proc {
            p.kill();
        }
        let _ = std::fs::remove_file(&e.path);
    }

    fn drop_exports(&mut self) {
        self.cancel_export();
        for e in self.done.drain(..) {
            let _ = std::fs::remove_file(&e.path);
        }
    }

    fn start_player(&mut self, at: f32) {
        self.stop_player();
        self.resume_on_release = false;
        let at = at.clamp(self.from, (self.to - 0.05).max(self.from));
        let id = media::next_id();
        let tracks = if self.silent {
            Vec::new()
        } else {
            self.settings(self.quality).tracks
        };
        let audio = tracks.iter().any(|&t| t);
        let req = PlayRequest {
            path: &self.source.path,
            from: at,
            to: self.to,
            size: (self.video_px.2 as u32, self.video_px.3 as u32),
            tracks: &tracks,
            still: false,
        };
        self.pos = at;
        self.frames = 0;
        self.hold_end = false;
        match media::play(req, id, self.pool.clone(), self.tx.clone()) {
            Ok(proc) => {
                self.player = Some(Player {
                    id,
                    proc,
                    still: false,
                    audio,
                });
                self.playing = true;
            }
            Err(e) => {
                eprintln!("ahri: preview: {e}");
                self.playing = false;
            }
        }
    }

    fn stop_player(&mut self) {
        if let Some(p) = self.player.take() {
            p.proc.kill();
        }
        self.frames = 0;
        self.hold_end = false;
        self.still_wanted = None;
    }

    fn pause(&mut self) {
        self.pos = self.current_pos();
        self.stop_player();
        self.playing = false;
    }

    fn current_pos(&self) -> f32 {
        if !self.playing {
            return self.pos;
        }
        if self.hold_end {
            return self.to;
        }
        (self.pos + self.frames as f32 / media::PREVIEW_FPS).min(self.to)
    }

    fn show_still(&mut self, at: f32) {
        if self.player.as_ref().is_some_and(|p| p.still) {
            self.still_wanted = Some(at);
            return;
        }
        if let Some(p) = self.player.take() {
            p.proc.kill();
        }
        let id = media::next_id();
        let req = PlayRequest {
            path: &self.source.path,
            from: at.min(self.source.duration - 0.02).max(0.0),
            to: self.source.duration,
            size: (self.video_px.2 as u32, self.video_px.3 as u32),
            tracks: &[],
            still: true,
        };
        match media::play(req, id, self.pool.clone(), self.tx.clone()) {
            Ok(proc) => {
                self.player = Some(Player {
                    id,
                    proc,
                    still: true,
                    audio: false,
                })
            }
            Err(e) => eprintln!("ahri: still: {e}"),
        }
    }

    pub fn media(&mut self, ev: Event) -> Outcome {
        match ev {
            Event::Frame { id, index, data } => {
                let Some(player) = self.player.as_ref().filter(|p| p.id == id) else {
                    self.pool.recycle(data);
                    return Outcome::Nothing;
                };
                if player.still {
                    self.player = None;
                    if let Some(at) = self.still_wanted.take() {
                        self.show_still(at);
                    }
                } else {
                    self.frames = index + 1;
                    self.hold_end = false;
                }
                let first = !self.started;
                if first {
                    self.started = true;
                    media::load_waves(&self.source.path, self.id, self.tx.clone());
                    self.ensure_export();
                }
                if let Some(old) = self.frame.replace(data) {
                    self.pool.recycle(old);
                }
                if first {
                    return self.resume_copy();
                }
                Outcome::Redraw
            }
            Event::Ended { id, failed } => {
                let Some(player) = self.player.take_if(|p| p.id == id) else {
                    return Outcome::Nothing;
                };
                if player.still {
                    if let Some(at) = self.still_wanted.take() {
                        self.show_still(at);
                    }
                    return Outcome::Nothing;
                }
                if self.frames == 0 && player.audio && failed && !self.silent {
                    eprintln!("ahri: preview with audio failed, playing without sound");
                    self.silent = true;
                    self.start_player(self.pos);
                } else if self.frames == 0 {
                    self.playing = false;
                } else if self.drag.is_none() {
                    self.start_player(self.from);
                    self.hold_end = true;
                }
                Outcome::Redraw
            }
            Event::Probed {
                review,
                secs,
                fps,
                size,
            } => {
                if review != self.id {
                    return Outcome::Nothing;
                }
                let mut changed = false;
                let mut stale = false;
                if let Some(size) = size.filter(|&s| s != self.src_size) {
                    self.src_size = size;
                    self.source.width = size.0;
                    stale = true;
                }
                if let Some(fps) = fps.filter(|f| (f - self.source.fps).abs() > 0.01) {
                    self.source.fps = fps;
                    stale = true;
                }
                if stale {
                    self.drop_exports();
                    self.source.calibration = 1.0;
                    changed = true;
                }
                if let Some(secs) = secs.filter(|s| (s - self.source.duration).abs() > 0.001) {
                    let full = !self.source.trimmed(self.from, self.to);
                    self.source.duration = secs;
                    if full || self.to > secs {
                        self.to = secs;
                    }
                    self.from = self.clamp_from(self.from);
                    self.pos = self.pos.clamp(self.from, self.to);
                    changed = true;
                }
                if !changed {
                    return Outcome::Nothing;
                }
                self.base_dirty = true;
                if self.started || self.copying {
                    self.ensure_export();
                    return self.resume_copy();
                }
                self.auto_quality();
                Outcome::Redraw
            }
            Event::Wave { review, track, peaks } => {
                let Some(t) = self.tracks.get_mut(track).filter(|_| review == self.id) else {
                    return Outcome::Nothing;
                };
                t.missing = peaks.is_none();
                t.peaks = peaks;
                if t.missing && t.on {
                    t.on = false;
                    if self.playing {
                        self.start_player(self.current_pos());
                    }
                }
                self.ensure_export();
                self.base_dirty = true;
                self.resume_copy()
            }
            Event::Progress { id, done } => {
                let Some(e) = self.export.as_mut().filter(|e| e.id == id) else {
                    return Outcome::Nothing;
                };
                e.progress = done;
                if self.copying {
                    self.base_dirty = true;
                    return Outcome::Redraw;
                }
                Outcome::Nothing
            }
            Event::Exported { id, result } => {
                let Some(e) = self.export.as_mut().filter(|e| e.id == id) else {
                    return Outcome::Nothing;
                };
                e.proc = None;
                self.base_dirty = true;
                match result {
                    Ok(size) => {
                        e.size = Some(size);
                        self.source.calibrate(&e.key, size);
                        if self.copying {
                            return self.finish();
                        }
                        self.ensure_export();
                        Outcome::Redraw
                    }
                    Err(err) => {
                        eprintln!("ahri: export failed: {err}");
                        let _ = std::fs::remove_file(&e.path);
                        self.export = None;
                        if self.copying {
                            self.copying = false;
                            return self.fail("Não foi possível preparar o vídeo", err);
                        }
                        Outcome::Redraw
                    }
                }
            }
        }
    }

    fn resume_copy(&mut self) -> Outcome {
        if !self.copying {
            return Outcome::Redraw;
        }
        match &self.export {
            Some(e) if e.size.is_some() => self.finish(),
            Some(_) => Outcome::Redraw,
            None => {
                self.copying = false;
                self.fail(
                    "Não foi possível preparar o vídeo",
                    "O ffmpeg não pôde ser iniciado.".into(),
                )
            }
        }
    }

    fn copy(&mut self) -> Outcome {
        if self.copying {
            return Outcome::Nothing;
        }
        self.ensure_export();
        if self.export.is_none() {
            return self.fail(
                "Não foi possível preparar o vídeo",
                "O ffmpeg não pôde ser iniciado.".into(),
            );
        }
        let Some(export) = &self.export else {
            return Outcome::Nothing;
        };
        if export.size.is_some() {
            return self.finish();
        }
        self.copying = true;
        self.base_dirty = true;
        Outcome::Redraw
    }

    fn fail(&mut self, title: &'static str, body: String) -> Outcome {
        self.failed = true;
        self.base_dirty = true;
        Outcome::Failed(title, body)
    }

    fn finish(&mut self) -> Outcome {
        let Some(export) = self.export.take() else {
            return Outcome::Nothing;
        };
        let out = match record::publish(&export.path, &self.source.path) {
            Ok(out) => out,
            Err(e) => {
                self.copying = false;
                self.base_dirty = true;
                let dir = self
                    .source
                    .path
                    .parent()
                    .unwrap_or(&self.source.path)
                    .display()
                    .to_string();
                self.export = Some(export);
                return self.fail(
                    "Não foi possível salvar o vídeo",
                    format!("{dir}: {}.", record::explain(&e)),
                );
            }
        };
        self.stop_player();
        self.drop_exports();
        let _ = std::fs::remove_file(&self.source.path);
        Outcome::Copied(out)
    }

    pub fn keep(&mut self) -> PathBuf {
        self.stop_player();
        self.drop_exports();
        let raw = &self.source.path;
        record::publish(raw, raw).unwrap_or_else(|e| {
            eprintln!("ahri: keep {}: {e}", raw.display());
            raw.clone()
        })
    }

    pub fn discard(&mut self) {
        let kept = self.keep();
        let tx = self.tx.clone();
        std::thread::spawn(move || match record::trash(&kept) {
            Ok(()) => {
                eprintln!("ahri: discarded {}", kept.display());
                let body = "Ela está na lixeira, caso precise.".into();
                let _ = tx.send(Msg::Confirm("Gravação descartada".into(), body));
            }
            Err(e) => {
                eprintln!("ahri: trash {}: {e}", kept.display());
                let body = format!(
                    "O vídeo continua em {}. Apague por lá se não precisar dele.",
                    kept.display()
                );
                let _ = tx.send(Msg::Notify("Não foi possível mover para a lixeira".into(), body));
            }
        });
    }

    fn toggle_play(&mut self) -> Outcome {
        if self.playing {
            self.pause();
        } else {
            let at = if self.pos >= self.to - 0.05 {
                self.from
            } else {
                self.pos
            };
            self.start_player(at);
        }
        Outcome::Redraw
    }

    fn toggle_track(&mut self, i: usize) -> Outcome {
        let Some(t) = self.tracks.get_mut(i).filter(|t| !t.missing) else {
            return Outcome::Nothing;
        };
        t.on = !t.on;
        self.base_dirty = true;
        if self.playing {
            self.start_player(self.current_pos());
        }
        self.ensure_export();
        Outcome::Redraw
    }

    fn set_quality(&mut self, q: Quality) -> Outcome {
        self.quality_auto = false;
        if q == self.quality {
            return Outcome::Nothing;
        }
        self.quality = q;
        self.base_dirty = true;
        self.ensure_export();
        Outcome::Redraw
    }

    fn step_quality(&mut self, d: isize) -> Outcome {
        let i = Quality::ALL.iter().position(|&q| q == self.quality).unwrap_or(0) as isize;
        let n = (i + d).clamp(0, Quality::ALL.len() as isize - 1) as usize;
        self.set_quality(Quality::ALL[n])
    }

    fn set_fps(&mut self, fps: u32) -> Outcome {
        if fps == self.fps {
            return Outcome::Nothing;
        }
        self.fps = fps;
        self.base_dirty = true;
        self.ensure_export();
        Outcome::Redraw
    }

    fn cycle_fps(&mut self) -> Outcome {
        let i = FPS.iter().position(|&f| f == self.fps).unwrap_or(0);
        self.set_fps(FPS[(i + 1) % FPS.len()])
    }

    fn min_clip(&self) -> f32 {
        MIN_CLIP.min(self.source.duration)
    }

    fn clamp_from(&self, t: f32) -> f32 {
        t.clamp(0.0, (self.to - self.min_clip()).max(0.0))
    }

    fn clamp_to(&self, t: f32) -> f32 {
        let d = self.source.duration;
        t.clamp((self.from + self.min_clip()).min(d), d)
    }

    fn trimmed_changed(&mut self) {
        self.base_dirty = true;
        self.ensure_export();
    }

    fn seek(&mut self, t: f32, held: bool) -> Outcome {
        if held {
            let now = std::time::Instant::now();
            if self.last_step.is_some_and(|at| now.duration_since(at) < HELD_STEP) {
                return Outcome::Nothing;
            }
            self.last_step = Some(now);
        }
        let t = t.clamp(self.from, self.to);
        if self.playing && !held {
            self.start_player(t);
            return Outcome::Redraw;
        }
        if self.playing {
            self.pause();
            self.resume_on_release = true;
        }
        self.pos = t;
        self.show_still(t);
        Outcome::Redraw
    }

    pub fn key_released(&mut self, key: Keysym) -> Outcome {
        if self.drag.is_some() || self.copying {
            self.resume_on_release = false;
            return Outcome::Nothing;
        }
        if matches!(key, Keysym::Left | Keysym::Right) && self.resume_on_release {
            self.start_player(self.pos);
            return Outcome::Redraw;
        }
        Outcome::Nothing
    }

    pub fn key(&mut self, key: Keysym, ctrl: bool, shift: bool, held: bool) -> Outcome {
        if (self.copying || self.drag.is_some()) && key != Keysym::Escape {
            return Outcome::Nothing;
        }
        match key {
            Keysym::Escape => {
                self.discard();
                Outcome::Close
            }
            Keysym::c | Keysym::C if ctrl => self.copy(),
            Keysym::Return => self.copy(),
            Keysym::space => self.toggle_play(),
            Keysym::_1 => self.toggle_track(0),
            Keysym::_2 => self.toggle_track(1),
            Keysym::Up => self.step_quality(-1),
            Keysym::Down => self.step_quality(1),
            Keysym::f | Keysym::F if !ctrl => self.cycle_fps(),
            Keysym::Left => self.seek(self.current_pos() - if shift { 0.1 } else { 1.0 }, held),
            Keysym::Right => self.seek(self.current_pos() + if shift { 0.1 } else { 1.0 }, held),
            Keysym::i | Keysym::I if !ctrl => {
                let t = self.current_pos();
                self.from = self.clamp_from(t);
                self.trimmed_changed();
                if self.playing {
                    self.start_player(self.from);
                } else {
                    self.pos = self.pos.max(self.from);
                }
                Outcome::Redraw
            }
            Keysym::o | Keysym::O if !ctrl => {
                let t = self.current_pos();
                self.to = self.clamp_to(t);
                self.trimmed_changed();
                if self.playing {
                    self.start_player(t.min(self.to));
                } else {
                    self.pos = self.pos.min(self.to);
                }
                Outcome::Redraw
            }
            _ => Outcome::Nothing,
        }
    }

    fn time_at(&self, x: f32) -> f32 {
        let b = self.lay.bar;
        ((x - b.x) / b.w).clamp(0.0, 1.0) * self.source.duration
    }

    fn x_at(&self, t: f32) -> f32 {
        let b = self.lay.bar;
        b.x + (t / self.source.duration).clamp(0.0, 1.0) * b.w
    }

    fn drag_at(&self, x: f32, y: f32) -> Option<(Drag, f32)> {
        let zone = self.lay.bar.grow(GRAB, GRAB / 2.0);
        if !zone.contains(x, y) {
            return None;
        }
        let (xf, xt) = (self.x_at(self.from), self.x_at(self.to));
        let (df, dt) = ((x - xf).abs(), (x - xt).abs());
        if df <= GRAB && df <= dt {
            Some((Drag::From, xf - x))
        } else if dt <= GRAB {
            Some((Drag::To, xt - x))
        } else {
            Some((Drag::Seek, 0.0))
        }
    }

    fn discard_rect(&self) -> R {
        let p = self.lay.panel;
        let s = self.scale;
        let w = text::width("descartar", 12.0 * s, Weight::Regular) / s + 6.0 + keycap_width("Esc", s);
        R::new(p.right() - 14.0 - w - 6.0, p.y + 7.0, w + 12.0, 26.0)
    }

    fn target_at(&self, x: f32, y: f32) -> Option<Target> {
        if self.discard_rect().contains(x, y) {
            return Some(Target::Discard);
        }
        if self.copying {
            return None;
        }
        let lay = &self.lay;
        if let Some((i, _)) = lay
            .cards
            .iter()
            .zip(&self.tracks)
            .enumerate()
            .find(|(_, (r, t))| !t.missing && r.contains(x, y))
        {
            return Some(Target::Card(i));
        }
        if let Some(i) = lay.rows.iter().position(|r| r.contains(x, y)) {
            return Some(Target::Quality(i));
        }
        if let Some(i) = lay.fps.iter().position(|r| r.contains(x, y)) {
            return Some(Target::Fps(i));
        }
        lay.button.contains(x, y).then_some(Target::Copy)
    }

    pub fn cursor_at(&self, x: f32, y: f32) -> Shape {
        if let Some(grip) = self.drag {
            return if grip.kind == Drag::Seek {
                Shape::Grabbing
            } else {
                Shape::EwResize
            };
        }
        if !self.copying {
            match self.drag_at(x, y) {
                Some((Drag::Seek, _)) => return Shape::Pointer,
                Some(_) => return Shape::EwResize,
                None => {}
            }
        }
        let video = !self.copying && self.lay.video_box.contains(x, y);
        if video || self.target_at(x, y).is_some() {
            Shape::Pointer
        } else {
            Shape::Default
        }
    }

    pub fn press(&mut self, x: f32, y: f32) -> Outcome {
        if self.copying {
            if self.target_at(x, y) == Some(Target::Discard) {
                self.discard();
                return Outcome::Close;
            }
            return Outcome::Nothing;
        }
        if let Some((kind, offset)) = self.drag_at(x, y) {
            let resume = self.playing || std::mem::take(&mut self.resume_on_release);
            if self.playing {
                self.pause();
            }
            self.drag = Some(Grip { kind, resume, offset });
            self.motion(x, y);
            return Outcome::Redraw;
        }
        if self.lay.video_box.contains(x, y) {
            return self.toggle_play();
        }
        match self.target_at(x, y) {
            Some(Target::Card(i)) => self.toggle_track(i),
            Some(Target::Quality(i)) => self.set_quality(Quality::ALL[i]),
            Some(Target::Fps(i)) => self.set_fps(FPS[i]),
            Some(Target::Copy) => self.copy(),
            Some(Target::Discard) => {
                self.discard();
                Outcome::Close
            }
            None => Outcome::Nothing,
        }
    }

    pub fn motion(&mut self, x: f32, y: f32) -> Outcome {
        let Some(grip) = self.drag else {
            return self.set_hover(self.target_at(x, y));
        };
        let t = self.time_at(x + grip.offset);
        let before = (self.pos, self.from, self.to);
        match grip.kind {
            Drag::From => {
                self.from = self.clamp_from(t);
                self.pos = self.from;
            }
            Drag::To => {
                self.to = self.clamp_to(t);
                self.pos = self.to;
            }
            Drag::Seek => self.pos = t.clamp(self.from, self.to),
        }
        if (self.pos, self.from, self.to) == before {
            return Outcome::Nothing;
        }
        if grip.kind != Drag::Seek {
            self.base_dirty = true;
        }
        self.show_still(self.pos);
        Outcome::Redraw
    }

    pub fn leave(&mut self) -> Outcome {
        self.set_hover(None)
    }

    pub fn focus_lost(&mut self) -> Outcome {
        let resumed = std::mem::take(&mut self.resume_on_release);
        if !resumed && !self.focused {
            return Outcome::Nothing;
        }
        self.focused = false;
        self.base_dirty = true;
        Outcome::Redraw
    }

    pub fn focus_gained(&mut self) -> Outcome {
        if self.focused {
            return Outcome::Nothing;
        }
        self.focused = true;
        self.base_dirty = true;
        Outcome::Redraw
    }

    fn set_hover(&mut self, hover: Option<Target>) -> Outcome {
        if hover == self.hover {
            return Outcome::Nothing;
        }
        self.hover = hover;
        self.base_dirty = true;
        Outcome::Redraw
    }

    pub fn release(&mut self) -> Outcome {
        let Some(grip) = self.drag.take() else {
            return Outcome::Nothing;
        };
        if grip.kind != Drag::Seek {
            self.trimmed_changed();
            if grip.kind == Drag::To {
                self.pos = self.from;
            }
        }
        if grip.resume {
            self.start_player(self.pos);
        } else if grip.kind == Drag::To {
            self.show_still(self.pos);
        }
        Outcome::Redraw
    }

    pub fn size(&self) -> (u32, u32) {
        (
            (self.lay.size.0 as f32 * ZOOM).round() as u32,
            (self.lay.size.1 as f32 * ZOOM).round() as u32,
        )
    }

    pub fn pixels(&self) -> (u32, u32) {
        self.px
    }

    fn dynamic_rect(&self) -> (usize, usize, usize, usize) {
        let s = self.scale;
        let v = self.lay.video_box;
        let b = self.lay.bar.grow(GRAB, 0.0);
        let x0 = ((v.x.min(b.x) * s).floor() as usize).saturating_sub(1);
        let y0 = ((v.y * s).floor() as usize).saturating_sub(1);
        let x1 = ((v.right().max(b.right()) * s).ceil() as usize + 1).min(self.px.0 as usize);
        let y1 = (((b.bottom() + LABELS_H) * s).ceil() as usize + 1).min(self.px.1 as usize);
        (x0, y0, x1 - x0, y1 - y0)
    }

    pub fn render(&mut self, canvas: &mut [u8], buffer_version: &mut u64) -> Option<(i32, i32, i32, i32)> {
        if self.base_dirty {
            self.render_base();
            self.base_dirty = false;
            self.version += 1;
        }
        let (x, y, w, h) = self.dynamic_rect();
        if *buffer_version == self.version {
            let stride = self.px.0 as usize * 4;
            let base = self.base.data();
            let (vx, vy, vw, vh) = self.video_px;
            let covered = self.frame.as_ref().is_some_and(|f| f.len() == vw * vh * 4);
            for row in y..y + h {
                let o = row * stride;
                if covered && (vy..vy + vh).contains(&row) {
                    canvas[o + x * 4..o + vx * 4].copy_from_slice(&base[o + x * 4..o + vx * 4]);
                    let (r0, r1) = (o + (vx + vw) * 4, o + (x + w) * 4);
                    canvas[r0..r1].copy_from_slice(&base[r0..r1]);
                } else {
                    canvas[o + x * 4..o + (x + w) * 4].copy_from_slice(&base[o + x * 4..o + (x + w) * 4]);
                }
            }
        } else {
            canvas.copy_from_slice(self.base.data());
            *buffer_version = self.version;
        }
        self.render_dynamic(canvas);
        if self.committed == self.version {
            return Some((x as i32, y as i32, w as i32, h as i32));
        }
        self.committed = self.version;
        None
    }

    fn render_dynamic(&self, data: &mut [u8]) {
        let s = self.scale;
        let (w, h) = self.px;
        let (vx, vy, vw, vh) = self.video_px;
        let stride = w as usize * 4;
        if let Some(frame) = self.frame.as_ref().filter(|f| f.len() == vw * vh * 4) {
            let row = vw * 4;
            for y in 0..vh {
                let dst = (vy + y) * stride + vx * 4;
                data[dst..dst + row].copy_from_slice(&frame[y * row..(y + 1) * row]);
            }
            self.round_video(data, stride);
        }
        let Some(mut pm) = PixmapMut::from_bytes(data, w, h) else {
            return;
        };
        let t = Transform::from_scale(s, s);
        if !self.playing && !self.resume_on_release && self.drag.is_none() {
            let v = self.lay.video;
            let (cx, cy) = (v.x + v.w / 2.0, v.y + v.h / 2.0);
            if let Some(c) = PathBuilder::from_circle(cx, cy, 20.0) {
                pm.fill_path(&c, &paint([0, 0, 0, 150]), FillRule::Winding, t, None);
            }
            let mut tri = PathBuilder::new();
            tri.move_to(cx - 5.0, cy - 8.0);
            tri.line_to(cx + 9.0, cy);
            tri.line_to(cx - 5.0, cy + 8.0);
            tri.close();
            if let Some(p) = tri.finish() {
                pm.fill_path(&p, &paint([255, 255, 255, 255]), FillRule::Winding, t, None);
            }
        }

        let b = self.lay.bar;
        let mid = b.y + b.h / 2.0;
        let (xf, xt) = (self.x_at(self.from), self.x_at(self.to));
        let pos = self.current_pos().clamp(self.from, self.to);
        let xp = self.x_at(pos);
        fill(&mut pm, R::new(b.x, mid - 2.0, b.w, 4.0), 2.0, RAIL, t);
        fill(&mut pm, R::new(xf, mid - 2.0, xt - xf, 4.0), 2.0, RANGE, t);
        if xp > xf {
            fill(&mut pm, R::new(xf, mid - 2.0, xp - xf, 4.0), 2.0, YELLOW, t);
        }
        fill(&mut pm, R::new(xf - 3.0, b.y, 6.0, b.h), 3.0, YELLOW, t);
        fill(&mut pm, R::new(xt - 3.0, b.y, 6.0, b.h), 3.0, YELLOW, t);
        fill(
            &mut pm,
            R::new(xp - 1.0, b.y + 2.0, 2.0, b.h - 4.0),
            1.0,
            [255, 255, 255, 255],
            t,
        );

        let (from_txt, to_txt) = (stamp(self.from), stamp(self.to));
        let stamp_w = |txt: &str| text::width(txt, 11.0 * s, Weight::Regular) / s;
        let (iw, ow) = (keycap_width("I", s), keycap_width("O", s));
        let key_y = b.bottom() + 3.5;
        let ix = b.x + stamp_w(&from_txt) + 6.0;
        let ox = b.right() - stamp_w(&to_txt) - 6.0 - ow;
        keycap_bg(&mut pm, ix, key_y, iw, false, t);
        keycap_bg(&mut pm, ox, key_y, ow, false, t);

        let mut c = Canvas {
            data,
            width: w,
            height: h,
        };
        keycap_text(&mut c, s, ix, key_y, "I", false, !self.focused);
        keycap_text(&mut c, s, ox, key_y, "O", false, !self.focused);
        let base = b.bottom() + 15.0;
        let clip = self.to - self.from;
        let center = if matches!(self.drag, Some(Grip { kind: Drag::Seek, .. })) {
            stamp(pos)
        } else {
            length(clip)
        };
        label(
            &mut c,
            s,
            b.x,
            base,
            11.0,
            Weight::Regular,
            MUTED,
            &from_txt,
            Align::Left,
        );
        label(
            &mut c,
            s,
            b.x + b.w / 2.0,
            base,
            11.0,
            Weight::Regular,
            SOFT,
            &center,
            Align::Center,
        );
        label(
            &mut c,
            s,
            b.right(),
            base,
            11.0,
            Weight::Regular,
            MUTED,
            &to_txt,
            Align::Right,
        );
    }

    fn round_video(&self, data: &mut [u8], stride: usize) {
        let (vx, vy, vw, vh) = self.video_px;
        let s = self.scale;
        let bx = self.lay.video_box;
        let (bx0, by0) = ((bx.x * s).round() as isize, (bx.y * s).round() as isize);
        let (bx1, by1) = ((bx.right() * s).round() as isize, (bx.bottom() * s).round() as isize);
        let r = (self.corners.len() as f32).sqrt() as isize;
        let base = self.base.data();
        for (cx, cy, fx, fy) in [
            (bx0, by0, false, false),
            (bx1 - r, by0, true, false),
            (bx0, by1 - r, false, true),
            (bx1 - r, by1 - r, true, true),
        ] {
            for j in 0..r {
                for i in 0..r {
                    let (ci, cj) = (if fx { r - 1 - i } else { i }, if fy { r - 1 - j } else { j });
                    let a = self.corners[(cj * r + ci) as usize] as u32;
                    if a == 255 {
                        continue;
                    }
                    let (x, y) = (cx + i, cy + j);
                    if x < vx as isize || y < vy as isize || x >= (vx + vw) as isize || y >= (vy + vh) as isize {
                        continue;
                    }
                    let o = y as usize * stride + x as usize * 4;
                    for k in 0..4 {
                        data[o + k] = ((data[o + k] as u32 * a + base[o + k] as u32 * (255 - a)) / 255) as u8;
                    }
                }
            }
        }
    }

    fn render_base(&mut self) {
        let s = self.scale;
        let t = Transform::from_scale(s, s);
        let (w, h) = self.px;
        let lay = self.lay;
        let exact: Vec<Option<u64>> = Quality::ALL.iter().map(|&q| self.exact(q)).collect();
        let sizes: Vec<u64> = Quality::ALL
            .iter()
            .zip(&exact)
            .map(|(&q, e)| e.unwrap_or_else(|| self.source.estimate(&self.settings(q))))
            .collect();
        let fixed: Vec<bool> = exact.iter().map(Option::is_some).collect();
        let q_sizes: Vec<(Quality, String, bool)> = Quality::ALL
            .iter()
            .zip(ordered(sizes, &fixed))
            .zip(&fixed)
            .map(|((&q, b), &known)| {
                if known {
                    (q, megabytes(b), true)
                } else {
                    (q, format!("~{}", megabytes(b)), false)
                }
            })
            .collect();
        let discard = self.discard_rect();
        self.base.data_mut().copy_from_slice(self.chrome.data());
        let mut pm = self.base.as_mut();

        for (i, (card, track)) in lay.cards.iter().zip(&self.tracks).enumerate() {
            let bg = if self.hover == Some(Target::Card(i)) {
                CARD_HOVER
            } else {
                CARD
            };
            fill(&mut pm, *card, 7.0, bg, t);
            let on = track.on && !track.missing;
            let ink = if on { TEXT } else { MUTED };
            let (ix, iy) = (card.x + 10.0, card.y + 9.0);
            if i == 0 {
                speaker(&mut pm, ix, iy, ink, t);
            } else {
                mic(&mut pm, ix, iy, ink, t);
            }
            if !track.missing {
                let kw = keycap_width(TRACK_KEYS[i], s);
                keycap_bg(&mut pm, card.right() - 42.0 - kw, card.y + 9.0, kw, false, t);
                let sw = R::new(card.right() - 10.0 - 24.0, card.y + 10.0, 24.0, 14.0);
                fill(&mut pm, sw, 7.0, if on { YELLOW } else { SWITCH_OFF }, t);
                let kx = if on { sw.right() - 7.0 } else { sw.x + 7.0 };
                if let Some(k) = PathBuilder::from_circle(kx, sw.y + 7.0, 5.0) {
                    pm.fill_path(
                        &k,
                        &paint(if on { PANEL } else { KNOB_OFF }),
                        FillRule::Winding,
                        t,
                        None,
                    );
                }
            }
            let area = R::new(card.x + 10.0, card.y + 31.0, card.w - 20.0, 18.0);
            let kept = (self.from / self.source.duration, self.to / self.source.duration);
            wave(&mut pm, area, track.peaks.as_deref(), on, kept, t);
        }

        for (i, (row, &q)) in lay.rows.iter().zip(&Quality::ALL).enumerate() {
            if q == self.quality {
                fill(&mut pm, *row, 6.0, SELECTED, t);
            } else if self.hover == Some(Target::Quality(i)) {
                fill(&mut pm, *row, 6.0, CARD, t);
            }
        }
        for (i, (seg, &f)) in lay.fps.iter().zip(&FPS).enumerate() {
            let bg = if f == self.fps {
                SELECTED
            } else if self.hover == Some(Target::Fps(i)) {
                SEG_HOVER
            } else {
                CARD
            };
            fill(&mut pm, *seg, 6.0, bg, t);
        }
        if self.hover == Some(Target::Discard) {
            fill(&mut pm, discard, 6.0, DANGER_HOVER, t);
        }
        let fps_kw = keycap_width("F", s);
        keycap_bg(&mut pm, lay.col.right() - fps_kw, lay.fps_label - 1.5, fps_kw, false, t);

        let btn = lay.button;
        let btn_bg = if self.hover == Some(Target::Copy) && !self.copying {
            YELLOW_HOVER
        } else {
            YELLOW
        };
        fill(&mut pm, btn, 7.0, btn_bg, t);
        let progress = self.export.as_ref().map(|e| e.progress).unwrap_or(0.0);
        if self.copying {
            fill(
                &mut pm,
                R::new(btn.x + 10.0, btn.bottom() - 11.0, btn.w - 20.0, 3.0),
                1.5,
                [0, 0, 0, 45],
                t,
            );
            fill(
                &mut pm,
                R::new(btn.x + 10.0, btn.bottom() - 11.0, (btn.w - 20.0) * progress, 3.0),
                1.5,
                INK,
                t,
            );
        }
        let esc_w = keycap_width("Esc", s);
        let esc_x = lay.panel.right() - 14.0 - text::width("descartar", 12.0 * s, Weight::Regular) / s - 6.0 - esc_w;
        keycap_bg(&mut pm, esc_x, lay.panel.y + 12.0, esc_w, false, t);
        let ctrl_w = keycap_width("Ctrl C", s);
        let ctrl_x = btn.right() - 10.0 - ctrl_w;
        if !self.copying {
            keycap_bg(&mut pm, ctrl_x, btn.y + 10.0, ctrl_w, true, t);
        }

        let mut c = Canvas {
            data: self.base.data_mut(),
            width: w,
            height: h,
        };
        let hx = lay.panel.x + 14.0;
        let hb = lay.panel.y + 25.0;
        let after = label(&mut c, s, hx, hb, 13.0, Weight::Medium, TEXT, "Gravação", Align::Left);
        let meta = format!(
            "{} · {}×{}",
            length(self.source.duration),
            self.src_size.0,
            self.src_size.1
        );
        label(
            &mut c,
            s,
            after + 8.0,
            hb,
            12.0,
            Weight::Regular,
            MUTED,
            &meta,
            Align::Left,
        );
        keycap_text(&mut c, s, esc_x, lay.panel.y + 12.0, "Esc", false, !self.focused);
        label(
            &mut c,
            s,
            lay.panel.right() - 14.0,
            hb,
            12.0,
            Weight::Regular,
            if self.hover == Some(Target::Discard) {
                DANGER_TEXT
            } else {
                MUTED
            },
            "descartar",
            Align::Right,
        );

        let section = |c: &mut Canvas, y: f32, txt: &str| {
            label(c, s, lay.col.x, y + 10.0, 10.0, Weight::Medium, MUTED, txt, Align::Left);
        };
        section(&mut c, lay.col.y, "ÁUDIO");
        for (i, (card, track)) in lay.cards.iter().zip(&self.tracks).enumerate() {
            let on = track.on && !track.missing;
            label(
                &mut c,
                s,
                card.x + 30.0,
                card.y + 21.0,
                12.0,
                Weight::Regular,
                if on { TEXT } else { TEXT_DIM },
                TRACK_NAMES[i],
                Align::Left,
            );
            if track.missing {
                label(
                    &mut c,
                    s,
                    card.right() - 10.0,
                    card.y + 21.0,
                    11.0,
                    Weight::Regular,
                    MUTED,
                    "sem faixa",
                    Align::Right,
                );
            } else {
                let key = TRACK_KEYS[i];
                let kx = card.right() - 42.0 - keycap_width(key, s);
                keycap_text(&mut c, s, kx, card.y + 9.0, key, false, !self.focused);
            }
        }
        section(&mut c, lay.quality_label, "QUALIDADE");
        for (row, (q, size, exact)) in lay.rows.iter().zip(&q_sizes) {
            let sel = *q == self.quality;
            let by = row.y + 18.5;
            label(
                &mut c,
                s,
                row.x + 8.0,
                by,
                12.0,
                Weight::Regular,
                if sel { [255; 4] } else { TEXT_DIM },
                q.label(),
                Align::Left,
            );
            let color = if sel && *exact {
                TEXT
            } else if sel {
                SOFT
            } else {
                MUTED
            };
            label(
                &mut c,
                s,
                row.right() - 8.0,
                by,
                11.0,
                Weight::Regular,
                color,
                size,
                Align::Right,
            );
        }
        section(&mut c, lay.fps_label, "FPS");
        keycap_text(
            &mut c,
            s,
            lay.col.right() - fps_kw,
            lay.fps_label - 1.5,
            "F",
            false,
            !self.focused,
        );
        for (seg, &f) in lay.fps.iter().zip(&FPS) {
            let sel = f == self.fps;
            label(
                &mut c,
                s,
                seg.x + seg.w / 2.0,
                seg.y + 18.5,
                12.0,
                Weight::Regular,
                if sel { [255; 4] } else { TEXT_DIM },
                &f.to_string(),
                Align::Center,
            );
        }
        let bb = btn.y + 23.0;
        if self.copying {
            let txt = format!("Preparando {}%", (progress * 100.0).round() as u32);
            label(
                &mut c,
                s,
                btn.x + 10.0,
                btn.y + 19.0,
                13.0,
                Weight::Medium,
                INK,
                &txt,
                Align::Left,
            );
        } else {
            label(
                &mut c,
                s,
                btn.x + 12.0,
                bb,
                13.0,
                Weight::Medium,
                INK,
                if self.failed {
                    "Tentar de novo"
                } else {
                    "Salvar e copiar"
                },
                Align::Left,
            );
            keycap_text(&mut c, s, ctrl_x, btn.y + 10.0, "Ctrl C", true, !self.focused);
        }
    }
}

impl Drop for Review {
    fn drop(&mut self) {
        self.stop_player();
        if let Some(e) = &self.export
            && let Some(p) = &e.proc
        {
            p.kill();
        }
    }
}

fn tenths(t: f32) -> u32 {
    (t.max(0.0) * 10.0).round() as u32
}

pub fn stamp(t: f32) -> String {
    let n = tenths(t);
    format!("{}:{:02},{}", n / 600, n / 10 % 60, n % 10)
}

pub fn length(t: f32) -> String {
    let n = tenths(t);
    if n < 600 { seconds(t) } else { stamp(t) }
}

pub fn seconds(t: f32) -> String {
    let n = tenths(t);
    format!("{},{} s", n / 10, n % 10)
}

fn ordered(mut sizes: Vec<u64>, fixed: &[bool]) -> Vec<u64> {
    let known = |range: std::ops::Range<usize>, sizes: &[u64]| {
        range
            .filter(|&j| fixed.get(j).copied().unwrap_or(false))
            .map(|j| sizes[j])
            .collect::<Vec<_>>()
    };
    for i in 0..sizes.len() {
        if fixed.get(i).copied().unwrap_or(false) {
            continue;
        }
        if let Some(&lo) = known(i + 1..sizes.len(), &sizes).iter().max() {
            sizes[i] = sizes[i].max(lo);
        }
        if let Some(&hi) = known(0..i, &sizes).iter().min() {
            sizes[i] = sizes[i].min(hi);
        }
    }
    sizes
}

pub fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb < 0.995 {
        format!("{} KB", (bytes as f64 / 1000.0).round().max(1.0) as u64)
    } else if mb < 9.95 {
        format!("{mb:.1} MB").replace('.', ",")
    } else {
        format!("{} MB", mb.round() as u64)
    }
}

pub struct Panel {
    pub layer: LayerSurface,
    pub viewport: WpViewport,
    pub review: Review,
    pub frame_pending: bool,
    pub dirty: bool,
    pub configured: bool,
    buffers: Vec<(Buffer, u64)>,
}

impl Panel {
    pub fn new(layer: LayerSurface, viewport: WpViewport, review: Review) -> Self {
        let (w, h) = review.size();
        layer.set_size(w, h);
        viewport.set_destination(w as i32, h as i32);
        Self {
            layer,
            viewport,
            review,
            frame_pending: false,
            dirty: true,
            configured: false,
            buffers: Vec::new(),
        }
    }

    pub fn present(&mut self, pool: &mut SlotPool) -> Result<(), String> {
        let (w, h) = self.review.pixels();
        let idx = match (0..self.buffers.len()).find(|&i| self.buffers[i].0.canvas(pool).is_some()) {
            Some(i) => i,
            None => {
                let (buffer, _) = pool
                    .create_buffer(w as i32, h as i32, w as i32 * 4, wl_shm::Format::Argb8888)
                    .map_err(|e| format!("create buffer: {e}"))?;
                self.buffers.push((buffer, u64::MAX));
                self.buffers.len() - 1
            }
        };
        let (buffer, version) = &mut self.buffers[idx];
        let canvas = buffer.canvas(pool).ok_or("buffer busy")?;
        let damage = self.review.render(canvas, version);
        let surface = self.layer.wl_surface();
        buffer.attach_to(surface).map_err(|e| format!("attach: {e:?}"))?;
        let (x, y, dw, dh) = damage.unwrap_or((0, 0, w as i32, h as i32));
        surface.damage_buffer(x, y, dw, dh);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_fits_video_and_column() {
        for src in [(1920, 1080), (400, 1200), (120, 80)] {
            let lay = Layout::new(src);
            assert!(lay.video.w <= lay.video_box.w && lay.video.h <= lay.video_box.h);
            assert!(lay.video.w <= src.0 as f32 * MAX_UPSCALE + 1.0);
            assert!(lay.button.bottom() <= lay.panel.bottom() - PAD + 0.01);
            assert!(lay.rows[2].bottom() < lay.button.y);
            assert!(lay.bar.bottom() + LABELS_H <= lay.panel.bottom() - PAD + 0.01);
            assert_eq!(lay.size.0 as f32, lay.panel.w + MARGIN * 2.0);
        }
    }

    #[test]
    fn labels_read_in_portuguese() {
        assert_eq!(seconds(4.26), "4,3 s");
        assert_eq!(seconds(12.6), "12,6 s");
        assert_eq!(megabytes(6_100_000), "6,1 MB");
        assert_eq!(megabytes(18_400_000), "18 MB");
        assert_eq!(megabytes(42_000), "42 KB");
    }

    #[test]
    fn loudness_maps_decibels() {
        assert_eq!(loudness(0.0), 0.0);
        assert_eq!(loudness(1.0), 1.0);
        assert!((loudness(10f32.powf(-24.0 / 20.0)) - 0.5).abs() < 0.001);
    }

    #[test]
    fn durations_share_one_rounding() {
        assert_eq!(
            (length(125.5), stamp(125.5)),
            ("2:05,5".to_string(), "2:05,5".to_string())
        );
        assert_eq!(
            (length(20.5), stamp(20.5)),
            ("20,5 s".to_string(), "0:20,5".to_string())
        );
        assert_eq!(
            (length(9.96), stamp(9.96)),
            ("10,0 s".to_string(), "0:10,0".to_string())
        );
        assert_eq!(
            (length(59.96), stamp(59.96)),
            ("1:00,0".to_string(), "1:00,0".to_string())
        );
        assert_eq!(length(5.44), "5,4 s");
    }

    #[test]
    fn sizes_switch_units_without_odd_roundings() {
        assert_eq!(megabytes(994_000), "994 KB");
        assert_eq!(megabytes(996_000), "1,0 MB");
        assert_eq!(megabytes(9_960_000), "10 MB");
        assert_eq!(megabytes(200), "1 KB");
    }

    #[test]
    fn ordered_respects_exact_sizes_and_keeps_estimates_monotonic() {
        assert_eq!(ordered(vec![300, 500, 100], &[false, true, false]), vec![500, 500, 100]);
        assert_eq!(ordered(vec![900, 200, 300], &[true, false, true]), vec![900, 300, 300]);
        assert_eq!(
            ordered(vec![900, 400, 100], &[false, false, false]),
            vec![900, 400, 100]
        );
        assert_eq!(ordered(vec![50, 400, 100], &[true, true, false]), vec![50, 400, 50]);
    }
}
