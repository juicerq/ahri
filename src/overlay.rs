use smithay_client_toolkit::reexports::client::protocol::{wl_output::WlOutput, wl_shm};
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::LayerSurface;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use tiny_skia::{
    BlendMode, Color, FillRule, IntRect, Mask, Paint, PathBuilder, Pixmap, PixmapMut, Point, Rect, Stroke, Transform,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use crate::capture::{Bare, Patch};
use crate::draw::{self, Mark, Sel, Tool};
use crate::text::{self, Canvas, Weight};

pub enum Mode {
    Shot {
        shot: Pixmap,
        bare: Option<Bare>,
        pointer: Option<Patch>,
        hidden: bool,
    },
    Record,
}

enum Drag {
    None,
    Selecting {
        start: Point,
        prev: Option<Sel>,
        moved: bool,
    },
    Marking(Mark),
    Resizing {
        orig: Sel,
        edges: Edges,
        grab: Point,
    },
    Moving {
        orig: Sel,
        from: Point,
    },
}

enum Step {
    Mark,
    Reselect(Option<Sel>, Vec<Mark>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Edges {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

impl Edges {
    fn any(&self) -> bool {
        self.left || self.right || self.top || self.bottom
    }

    fn cursor(&self) -> Shape {
        match (self.left, self.right, self.top, self.bottom) {
            (true, _, true, _) | (_, true, _, true) => Shape::NwseResize,
            (true, _, _, true) | (_, true, true, _) => Shape::NeswResize,
            (true, _, _, _) | (_, true, _, _) => Shape::EwResize,
            _ => Shape::NsResize,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Tool(Tool),
    ColorButton,
    Copy,
    Swatch(usize),
    Bar,
    Panel,
}

impl Hit {
    fn clickable(self) -> bool {
        !matches!(self, Hit::Bar | Hit::Panel)
    }
}

pub enum Outcome {
    Nothing,
    Redraw,
    Close,
    Copy,
    Record(Sel),
}

const BTN: f32 = 36.0;
const PAD: f32 = 6.0;
const MARK_WIDTH: f32 = 4.0;
const MIN_SEL: f32 = 4.0;
const MIN_RECORD: f32 = 16.0;
const RING_GAP: f32 = 4.0;
const GRAB: f32 = 8.0;
const GRAB_INSIDE: f32 = 4.0;
const SNAP: f32 = 3.0;
const ICON: (u8, u8, u8) = (0xe6, 0xe7, 0xea);
const BUTTONS: f32 = 6.0;

pub struct Overlay {
    pub layer: LayerSurface,
    pub viewport: WpViewport,
    mode: Mode,
    pub output: Option<WlOutput>,
    pub logical: (u32, u32),
    pub scale: f32,
    pub size: Option<(u32, u32)>,
    buffers: Vec<Buffer>,
    sel: Option<Sel>,
    drag: Drag,
    marks: Vec<Mark>,
    history: Vec<Step>,
    tool: Tool,
    color: usize,
    palette_open: bool,
    hover: Option<Hit>,
    pointer: Point,
    pub frame_pending: bool,
    pub dirty: bool,
    mask: Option<(Sel, Mask)>,
    dimmed: Option<Vec<u8>>,
    ring: Option<Sel>,
    stopping: bool,
    space: bool,
}

impl Overlay {
    pub fn new(layer: LayerSurface, viewport: WpViewport, mode: Mode) -> Self {
        Self {
            layer,
            viewport,
            mode,
            output: None,
            logical: (0, 0),
            scale: 1.0,
            size: None,
            buffers: Vec::new(),
            sel: None,
            drag: Drag::None,
            marks: Vec::new(),
            history: Vec::new(),
            tool: Tool::Draw,
            color: 0,
            palette_open: false,
            hover: None,
            pointer: Point::zero(),
            frame_pending: false,
            dirty: true,
            mask: None,
            dimmed: None,
            ring: None,
            stopping: false,
            space: false,
        }
    }

    pub fn is_shot(&self) -> bool {
        matches!(self.mode, Mode::Shot { .. })
    }

    pub fn configure(&mut self, w: u32, h: u32) {
        self.logical = (w, h);
        let (bw, bh) = match &self.mode {
            Mode::Shot { shot, .. } => (shot.width(), shot.height()),
            Mode::Record => (w, h),
        };
        self.scale = bw as f32 / w as f32;
        if self.size != Some((bw, bh)) {
            self.size = Some((bw, bh));
            self.buffers.clear();
        }
        self.viewport.set_destination(w as i32, h as i32);
        self.dirty = true;
    }

    pub fn to_buffer(&self, pos: (f64, f64)) -> Point {
        Point::from_xy(pos.0 as f32 * self.scale, pos.1 as f32 * self.scale)
    }

    fn bounded(&self, p: Point) -> Point {
        let Some((w, h)) = self.size else { return p };
        let snap = SNAP * self.scale;
        let fit = |v: f32, max: f32| {
            let v = v.clamp(0.0, max);
            if v <= snap {
                0.0
            } else if v >= max - snap {
                max
            } else {
                v.round()
            }
        };
        Point::from_xy(fit(p.x, w as f32), fit(p.y, h as f32))
    }

    fn min_sel(&self) -> f32 {
        let min = if self.is_shot() { MIN_SEL } else { MIN_RECORD };
        (min * self.scale).round().max(1.0)
    }

    pub fn takes_keys(&self) -> bool {
        self.ring.is_none()
    }

    pub fn press(&mut self, p: Point) -> Outcome {
        self.pointer = p;
        if let Some(hit) = self.hit(p) {
            return match hit {
                Hit::Tool(tool) => self.set_tool(tool),
                Hit::ColorButton => self.toggle_palette(),
                Hit::Copy => Outcome::Copy,
                Hit::Swatch(i) => self.pick_color(i),
                Hit::Bar | Hit::Panel => Outcome::Nothing,
            };
        }
        if self.palette_open {
            self.palette_open = false;
            return Outcome::Redraw;
        }
        if let Some(sel) = self.sel.filter(|_| self.space && self.is_shot()) {
            self.drag = Drag::Moving { orig: sel, from: p };
            return Outcome::Redraw;
        }
        if let Some((sel, edges)) = self.edges_at(p) {
            let grab = Point::from_xy(
                match (edges.left, edges.right) {
                    (true, _) => sel.x - p.x,
                    (_, true) => sel.x + sel.w - p.x,
                    _ => 0.0,
                },
                match (edges.top, edges.bottom) {
                    (true, _) => sel.y - p.y,
                    (_, true) => sel.y + sel.h - p.y,
                    _ => 0.0,
                },
            );
            self.drag = Drag::Resizing { orig: sel, edges, grab };
            return Outcome::Redraw;
        }
        if self.is_shot() && self.sel.is_some_and(|s| s.contains(p)) {
            let color = draw::palette(self.color);
            let p = clamp(p, self.mark_bounds());
            self.drag = Drag::Marking(match self.tool {
                Tool::Draw => Mark::Draw(vec![p], color),
                Tool::Arrow => Mark::Arrow(p, p, color),
                Tool::Rect => Mark::Rect(p, p, color),
                Tool::Ellipse => Mark::Ellipse(p, p, color),
            });
            return Outcome::Redraw;
        }
        let start = self.bounded(p);
        self.drag = Drag::Selecting {
            start,
            prev: self.sel,
            moved: false,
        };
        self.hover = None;
        Outcome::Redraw
    }

    pub fn motion(&mut self, p: Point, shift: bool) -> Outcome {
        let last = std::mem::replace(&mut self.pointer, p);
        let grab = match &self.drag {
            Drag::Resizing { grab, .. } => *grab,
            _ => Point::zero(),
        };
        let target = self.bounded(Point::from_xy(p.x + grab.x, p.y + grab.y));
        let min = self.min_sel();
        let slop = MIN_SEL * self.scale;
        let max = self.size.map_or((f32::MAX, f32::MAX), |(w, h)| (w as f32, h as f32));
        let bounds = self.mark_bounds();
        match &mut self.drag {
            Drag::None => {
                let hover = self.hit(p).filter(|h| h.clickable());
                if hover == self.hover {
                    return Outcome::Nothing;
                }
                self.hover = hover;
            }
            Drag::Selecting { start, moved, .. } => {
                if !*moved && (target.x - start.x).abs().max((target.y - start.y).abs()) < slop {
                    return Outcome::Nothing;
                }
                if *moved && self.space {
                    start.x = (start.x + p.x - last.x).clamp(0.0, max.0);
                    start.y = (start.y + p.y - last.y).clamp(0.0, max.1);
                }
                *moved = true;
                self.sel = Some(Sel::from_points(
                    Point::from_xy(start.x.round(), start.y.round()),
                    target,
                ));
            }
            Drag::Resizing { orig, edges, .. } => self.sel = Some(resize(*orig, *edges, target, min, max)),
            Drag::Moving { orig, from } => {
                let x = (orig.x + p.x - from.x).round().clamp(0.0, (max.0 - orig.w).max(0.0));
                let y = (orig.y + p.y - from.y).round().clamp(0.0, (max.1 - orig.h).max(0.0));
                self.sel = Some(Sel { x, y, ..*orig });
            }
            Drag::Marking(Mark::Draw(points, _)) => {
                let p = clamp(p, bounds);
                if points.last().is_some_and(|l| (l.x - p.x).hypot(l.y - p.y) < 1.0) {
                    return Outcome::Nothing;
                }
                points.push(p);
            }
            Drag::Marking(Mark::Arrow(start, end, _)) => {
                let aim = if shift { draw::snap_angle(*start, p) } else { p };
                *end = bounds.map_or(aim, |b| draw::fit(*start, aim, b));
            }
            Drag::Marking(Mark::Rect(start, end, _) | Mark::Ellipse(start, end, _)) => {
                *end = match (shift, bounds) {
                    (true, Some(b)) => draw::fit(*start, draw::squared(*start, p), b),
                    (true, None) => draw::squared(*start, p),
                    (false, _) => clamp(p, bounds),
                };
            }
        }
        Outcome::Redraw
    }

    pub fn shift_changed(&mut self, shift: bool) -> Outcome {
        match self.drag {
            Drag::Marking(Mark::Arrow(..) | Mark::Rect(..) | Mark::Ellipse(..)) => self.motion(self.pointer, shift),
            _ => Outcome::Nothing,
        }
    }

    pub fn release(&mut self) -> Outcome {
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        let min = self.min_sel();
        match drag {
            Drag::None => Outcome::Nothing,
            Drag::Marking(mark) if !mark.visible() => Outcome::Redraw,
            Drag::Marking(mark) => {
                self.marks.push(mark);
                self.history.push(Step::Mark);
                Outcome::Redraw
            }
            Drag::Resizing { orig, .. } => {
                if self.sel.is_none_or(|s| s.w < min || s.h < min) {
                    self.sel = Some(orig);
                }
                Outcome::Redraw
            }
            Drag::Moving { orig, .. } => {
                if self.sel != Some(orig) {
                    self.history.push(Step::Reselect(Some(orig), self.marks.clone()));
                }
                Outcome::Redraw
            }
            Drag::Selecting { moved: false, .. } => Outcome::Redraw,
            Drag::Selecting { prev, .. } => match self.sel {
                Some(sel) if sel.w >= min && sel.h >= min => {
                    if prev.is_some() {
                        let marks = std::mem::take(&mut self.marks);
                        self.history.push(Step::Reselect(prev, marks));
                    }
                    if self.is_shot() {
                        Outcome::Redraw
                    } else {
                        Outcome::Record(sel)
                    }
                }
                _ => {
                    self.sel = prev;
                    Outcome::Redraw
                }
            },
        }
    }

    fn edges_at(&self, p: Point) -> Option<(Sel, Edges)> {
        if !self.is_shot() {
            return None;
        }
        let sel = self.sel?;
        let g = GRAB * self.scale;
        let inner = GRAB_INSIDE * self.scale;
        let (gx, gy) = (inner.min(sel.w / 3.0), inner.min(sel.h / 3.0));
        let (x0, y0, x1, y1) = (sel.x, sel.y, sel.x + sel.w, sel.y + sel.h);
        if p.x < x0 - g || p.x > x1 + g || p.y < y0 - g || p.y > y1 + g {
            return None;
        }
        let edges = Edges {
            left: p.x <= x0 + gx,
            right: p.x >= x1 - gx,
            top: p.y <= y0 + gy,
            bottom: p.y >= y1 - gy,
        };
        let edges = Edges {
            left: edges.left && !(edges.right && (p.x - x1).abs() < (p.x - x0).abs()),
            right: edges.right && !(edges.left && (p.x - x0).abs() <= (p.x - x1).abs()),
            top: edges.top && !(edges.bottom && (p.y - y1).abs() < (p.y - y0).abs()),
            bottom: edges.bottom && !(edges.top && (p.y - y0).abs() <= (p.y - y1).abs()),
        };
        edges.any().then_some((sel, edges))
    }

    pub fn cursor_at(&self, p: Point) -> Shape {
        match &self.drag {
            Drag::Resizing { edges, .. } => return edges.cursor(),
            Drag::Moving { .. } => return Shape::Grabbing,
            Drag::None => {}
            _ => return Shape::Crosshair,
        }
        match self.hit(p) {
            Some(hit) if hit.clickable() => return Shape::Pointer,
            Some(_) => return Shape::Default,
            None => {}
        }
        if self.space && self.sel.is_some() && self.is_shot() {
            return Shape::Grab;
        }
        match self.edges_at(p) {
            Some((_, edges)) if !self.palette_open => edges.cursor(),
            _ => Shape::Crosshair,
        }
    }

    pub fn arm(&mut self, capture: Sel) {
        self.ring = Some(capture);
        self.sel = None;
        self.drag = Drag::None;
        self.dirty = true;
    }

    pub fn record_box(&self, sel: Sel) -> (i32, i32, i32, i32) {
        let align_up = |v: i32, to: i32| (v + to - 1) / to * to;
        let screen = (self.logical.0 as i32, self.logical.1 as i32);
        let x0 = ((sel.x / self.scale).floor() as i32).clamp(0, screen.0) & !1;
        let y0 = ((sel.y / self.scale).floor() as i32).clamp(0, screen.1) & !1;
        let x1 = ((sel.x + sel.w) / self.scale).ceil() as i32;
        let y1 = ((sel.y + sel.h) / self.scale).ceil() as i32;
        let w = align_up(x1 - x0, 4).min((screen.0 - x0) & !3);
        let h = align_up(y1 - y0, 2).min((screen.1 - y0) & !1);
        (x0, y0, w, h)
    }

    pub fn set_space(&mut self, held: bool) -> Shape {
        self.space = held;
        self.cursor_at(self.pointer)
    }

    pub fn pointer_pending(&self) -> bool {
        matches!(self.mode, Mode::Shot { bare: Some(_), .. })
    }

    fn resolve_pointer(&mut self) {
        if let Mode::Shot {
            shot, bare, pointer, ..
        } = &mut self.mode
            && let Some(bare) = bare.take()
        {
            *pointer = bare.patch(shot);
        }
    }

    pub fn toggle_pointer(&mut self) -> Outcome {
        self.resolve_pointer();
        let Mode::Shot {
            shot,
            pointer: Some(patch),
            hidden,
            ..
        } = &mut self.mode
        else {
            return Outcome::Nothing;
        };
        if !patch.swap(shot) {
            return Outcome::Nothing;
        }
        *hidden = !*hidden;
        self.dimmed = None;
        Outcome::Redraw
    }

    pub fn untouched(&self) -> bool {
        self.sel.is_none() && self.marks.is_empty() && matches!(self.drag, Drag::None)
    }

    pub fn set_stopping(&mut self) -> Outcome {
        self.stopping = true;
        Outcome::Redraw
    }

    pub fn set_tool(&mut self, tool: Tool) -> Outcome {
        self.tool = tool;
        self.palette_open = false;
        Outcome::Redraw
    }

    fn toggle_palette(&mut self) -> Outcome {
        if !self.palette_open && self.toolbar_rect().is_none() {
            return Outcome::Nothing;
        }
        self.palette_open = !self.palette_open;
        Outcome::Redraw
    }

    fn pick_color(&mut self, i: usize) -> Outcome {
        self.color = i % draw::PALETTE.len();
        self.palette_open = false;
        Outcome::Redraw
    }

    pub fn number(&mut self, n: usize) -> Outcome {
        if self.palette_open {
            return match n {
                1..=6 => self.pick_color(n - 1),
                _ => Outcome::Nothing,
            };
        }
        match n {
            1 => self.set_tool(Tool::Draw),
            2 => self.set_tool(Tool::Arrow),
            3 => self.set_tool(Tool::Rect),
            4 => self.set_tool(Tool::Ellipse),
            5 => self.toggle_palette(),
            _ => Outcome::Nothing,
        }
    }

    pub fn next_color(&mut self) -> Outcome {
        self.color = (self.color + 1) % draw::PALETTE.len();
        Outcome::Redraw
    }

    pub fn undo(&mut self) -> Outcome {
        if !matches!(self.drag, Drag::None) {
            return Outcome::Nothing;
        }
        match self.history.pop() {
            Some(Step::Mark) => {
                self.marks.pop();
                Outcome::Redraw
            }
            Some(Step::Reselect(sel, marks)) => {
                self.sel = sel;
                self.marks = marks;
                self.palette_open = false;
                Outcome::Redraw
            }
            None => Outcome::Nothing,
        }
    }

    pub fn escape(&mut self) -> Outcome {
        if self.palette_open {
            self.palette_open = false;
            return Outcome::Redraw;
        }
        Outcome::Close
    }

    pub fn export(&self) -> Option<Pixmap> {
        let Mode::Shot { shot, .. } = &self.mode else {
            return None;
        };
        let (x, y, w, h) = match self.sel {
            Some(sel) => sel.snapped(shot.width(), shot.height()),
            None => (0, 0, shot.width(), shot.height()),
        };
        let mut out = shot.clone_rect(IntRect::from_xywh(x as i32, y as i32, w, h)?)?;
        let t = Transform::from_translate(-(x as f32), -(y as f32));
        for mark in &self.marks {
            draw::draw_mark(&mut out.as_mut(), mark, MARK_WIDTH * self.scale, t, None);
        }
        Some(out)
    }

    fn reselecting(&self) -> bool {
        matches!(self.drag, Drag::Selecting { moved: true, .. })
    }

    fn mark_bounds(&self) -> Option<Rect> {
        let sel = self.sel?;
        let inset = MARK_WIDTH * self.scale / 2.0;
        Rect::from_ltrb(
            sel.x + inset,
            sel.y + inset,
            sel.x + sel.w - inset,
            sel.y + sel.h - inset,
        )
    }

    fn visible_marks(&self) -> impl Iterator<Item = &Mark> {
        let hidden = self.reselecting();
        let current = match &self.drag {
            Drag::Marking(mark) => Some(mark),
            _ => None,
        };
        self.marks.iter().filter(move |_| !hidden).chain(current)
    }

    fn toolbar_rect(&self) -> Option<Rect> {
        if !self.is_shot() || self.reselecting() || matches!(self.drag, Drag::Resizing { .. } | Drag::Moving { .. }) {
            return None;
        }
        let sel = self.sel?;
        let (fw, fh) = (self.size?.0 as f32, self.size?.1 as f32);
        let s = self.scale;
        let (w, h) = ((BTN * BUTTONS + PAD * (BUTTONS + 1.0)) * s, (BTN + PAD * 2.0) * s);
        let gap = 8.0 * s;
        let x = (sel.x + sel.w - w).clamp(0.0, (fw - w).max(0.0));
        let y = if sel.y + sel.h + gap + h <= fh {
            sel.y + sel.h + gap
        } else if sel.y - gap - h >= 0.0 {
            sel.y - gap - h
        } else {
            (sel.y + sel.h - h - gap).clamp(0.0, (fh - h).max(0.0))
        };
        Rect::from_xywh(x, y, w, h)
    }

    fn button_rects(&self) -> Option<[(Hit, Rect); 6]> {
        let bar = self.toolbar_rect()?;
        let s = self.scale;
        let b = |i: f32| {
            Rect::from_xywh(
                bar.x() + (PAD + i * (BTN + PAD)) * s,
                bar.y() + PAD * s,
                BTN * s,
                BTN * s,
            )
        };
        Some([
            (Hit::Tool(Tool::Draw), b(0.0)?),
            (Hit::Tool(Tool::Arrow), b(1.0)?),
            (Hit::Tool(Tool::Rect), b(2.0)?),
            (Hit::Tool(Tool::Ellipse), b(3.0)?),
            (Hit::ColorButton, b(4.0)?),
            (Hit::Copy, b(5.0)?),
        ])
    }

    fn swatch_rects(&self) -> Option<Vec<(Hit, Rect)>> {
        if !self.palette_open {
            return None;
        }
        let bar = self.toolbar_rect()?;
        let (fw, fh) = (self.size?.0 as f32, self.size?.1 as f32);
        let s = self.scale;
        let n = draw::PALETTE.len() as f32;
        let (w, h) = ((BTN * n + PAD * (n + 1.0)) * s, bar.height());
        let gap = 6.0 * s;
        let x = (bar.right() - w).clamp(0.0, (fw - w).max(0.0));
        let fits_below = bar.bottom() + gap + h <= fh;
        let fits_above = bar.top() - gap - h >= 0.0;
        let bar_above = self.sel.is_some_and(|sel| bar.bottom() <= sel.y + 0.5);
        let y = if fits_above && (bar_above || !fits_below) {
            bar.top() - gap - h
        } else if fits_below {
            bar.bottom() + gap
        } else {
            (bar.top() - gap - h).max(0.0)
        };
        (0..draw::PALETTE.len())
            .map(|i| {
                let r = Rect::from_xywh(x + (PAD + i as f32 * (BTN + PAD)) * s, y + PAD * s, BTN * s, BTN * s)?;
                Some((Hit::Swatch(i), r))
            })
            .collect()
    }

    fn palette_rect(&self) -> Option<Rect> {
        let swatches = self.swatch_rects()?;
        let (first, last) = (swatches.first()?.1, swatches.last()?.1);
        let pad = PAD * self.scale;
        Rect::from_ltrb(
            first.left() - pad,
            first.top() - pad,
            last.right() + pad,
            last.bottom() + pad,
        )
    }

    fn hit(&self, p: Point) -> Option<Hit> {
        let inside = |r: &Rect| p.x >= r.left() && p.x <= r.right() && p.y >= r.top() && p.y <= r.bottom();
        self.swatch_rects()
            .into_iter()
            .flatten()
            .chain(self.button_rects().into_iter().flatten())
            .find(|(_, r)| inside(r))
            .map(|(h, _)| h)
            .or_else(|| self.palette_rect().filter(inside).map(|_| Hit::Panel))
            .or_else(|| self.toolbar_rect().filter(inside).map(|_| Hit::Bar))
    }

    fn render(&self, data: &mut [u8], w: u32, h: u32) {
        match &self.mode {
            Mode::Shot { shot, .. } => {
                match &self.dimmed {
                    Some(dimmed) => data.copy_from_slice(dimmed),
                    None => draw::dim_into(data, shot.data()),
                }
                if let Some(sel) = self.sel {
                    draw::copy_rect(data, shot.data(), w, sel.snapped(w, h));
                }
            }
            Mode::Record if self.ring.is_some() => draw::fill_solid(data, [0, 0, 0, 0]),
            Mode::Record => draw::fill_solid(data, [0, 0, 0, 90]),
        }
        {
            let Some(mut frame) = PixmapMut::from_bytes(data, w, h) else {
                return;
            };
            match &self.mode {
                Mode::Shot { .. } => {
                    if let Some(sel) = self.sel {
                        let mask = self.mask.as_ref().map(|(_, m)| m);
                        let width = MARK_WIDTH * self.scale;
                        for mark in self.visible_marks() {
                            draw::draw_mark(&mut frame, mark, width, Transform::identity(), mask);
                        }
                        draw::selection_frame(&mut frame, &sel, 0.0, draw::frame_white(), self.scale);
                    }
                    self.render_toolbar(&mut frame);
                }
                Mode::Record => {
                    if let Some(ring) = self.ring {
                        draw::record_ring(&mut frame, &ring, RING_GAP, self.scale, self.stopping);
                    } else if let Some(sel) = self.sel
                        && let Some(rect) = sel.rect()
                    {
                        let clear = Paint {
                            blend_mode: BlendMode::Clear,
                            ..Paint::default()
                        };
                        frame.fill_rect(rect, &clear, Transform::identity(), None);
                        draw::selection_frame(&mut frame, &sel, 0.0, draw::frame_white(), self.scale);
                    }
                }
            }
        }
        if self.ring.is_some() {
            return;
        }
        if (self.reselecting() || matches!(self.drag, Drag::Resizing { .. }))
            && let Some(sel) = self.sel
        {
            let (x0, y0, mut sw, mut sh) = sel.snapped(w, h);
            if !self.is_shot() {
                let (_, _, rw, rh) = self.record_box(sel);
                (sw, sh) = (rw.max(0) as u32, rh.max(0) as u32);
            }
            let gap = 6.0 * self.scale;
            self.render_pill(data, (w, h), &format!("{sw} × {sh}"), 12.0, |pw, ph| {
                let x = (x0 as f32).clamp(0.0, (w as f32 - pw).max(0.0));
                let y = if y0 as f32 - gap - ph >= 0.0 {
                    y0 as f32 - gap - ph
                } else {
                    (y0 as f32 + gap).min((h as f32 - ph).max(0.0))
                };
                (x, y)
            });
        }
        if self.sel.is_none() && matches!(self.drag, Drag::None | Drag::Selecting { moved: false, .. }) {
            let hint = match &self.mode {
                Mode::Shot {
                    bare: None,
                    pointer: None,
                    ..
                } => "Arraste para selecionar  ·  Enter copia a tela inteira  ·  Esc cancela",
                Mode::Shot { hidden: false, .. } => {
                    "Arraste para selecionar  ·  Enter copia a tela inteira  ·  P esconde o ponteiro  ·  Esc cancela"
                }
                Mode::Shot { hidden: true, .. } => {
                    "Arraste para selecionar  ·  Enter copia a tela inteira  ·  P mostra o ponteiro  ·  Esc cancela"
                }
                Mode::Record => "Arraste para escolher a área da gravação  ·  Esc cancela",
            };
            self.render_pill(data, (w, h), hint, 14.0, |pw, ph| {
                ((w as f32 - pw) / 2.0, (h as f32 - ph) / 2.0)
            });
        }
    }

    fn render_pill(
        &self,
        data: &mut [u8],
        (w, h): (u32, u32),
        txt: &str,
        size: f32,
        place: impl FnOnce(f32, f32) -> (f32, f32),
    ) {
        let s = self.scale;
        let px = size * s;
        let tw = text::width(txt, px, Weight::Medium);
        if tw <= 0.0 {
            return;
        }
        let pad = size / 2.0 * s;
        let (pw, ph) = (tw + 2.0 * pad, px * 5.0 / 3.0);
        let (x, y) = place(pw, ph);
        if let Some(mut frame) = PixmapMut::from_bytes(data, w, h)
            && let Some(pill) = Rect::from_xywh(x, y, pw, ph).and_then(|r| draw::rounded(r, ph / 4.0))
        {
            frame.fill_path(
                &pill,
                &draw::paint(draw::rgba(20, 21, 24, 225)),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        let mut canvas = Canvas {
            data,
            width: w,
            height: h,
        };
        let baseline = (y + ph / 2.0 + px * 0.36).round();
        text::draw(
            &mut canvas,
            (x + pad).round(),
            baseline,
            px,
            Weight::Medium,
            [ICON.0, ICON.1, ICON.2, 255],
            txt,
        );
    }

    fn ensure_mask(&mut self, sel: Sel, w: u32, h: u32) {
        if self.mask.as_ref().is_some_and(|(s, _)| *s == sel) {
            return;
        }
        self.mask = Mask::new(w, h).zip(sel.rect()).map(|(mut mask, rect)| {
            mask.fill_path(
                &PathBuilder::from_rect(rect),
                FillRule::Winding,
                false,
                Transform::identity(),
            );
            (sel, mask)
        });
    }

    fn render_toolbar(&self, frame: &mut PixmapMut) {
        let (Some(bar), Some(buttons)) = (self.toolbar_rect(), self.button_rects()) else {
            return;
        };
        let s = self.scale;
        let id = Transform::identity();
        let bg = draw::paint(draw::rgba(32, 34, 37, 255));
        let edge = draw::paint(draw::rgba(255, 255, 255, 44));
        let active = draw::paint(draw::rgba(255, 255, 255, 40));
        let hovered = draw::paint(draw::rgba(255, 255, 255, 20));
        let icon = draw::rgba(ICON.0, ICON.1, ICON.2, 255);
        let current = draw::palette(self.color);
        panel(frame, bar, &bg, &edge, s);
        for (hit, r) in buttons {
            if hit == Hit::Copy {
                copy_button(frame, r, self.hover == Some(hit), s);
                continue;
            }
            let on = match hit {
                Hit::Tool(tool) => tool == self.tool,
                _ => self.palette_open,
            };
            let fill = if on {
                Some(&active)
            } else if self.hover == Some(hit) {
                Some(&hovered)
            } else {
                None
            };
            if let Some(fill) = fill
                && let Some(path) = draw::rounded(r, 6.0 * s)
            {
                frame.fill_path(&path, fill, FillRule::Winding, id, None);
            }
            let inset = 9.0 * s;
            let (x0, y0, x1, y1) = (r.left() + inset, r.top() + inset, r.right() - inset, r.bottom() - inset);
            let glyph = match hit {
                Hit::Tool(Tool::Draw) => {
                    let n = 12;
                    Mark::Draw(
                        (0..=n)
                            .map(|i| {
                                let t = i as f32 / n as f32;
                                let y = (y0 + y1) / 2.0 + (t * std::f32::consts::TAU).sin() * (y1 - y0) * 0.3;
                                Point::from_xy(x0 + t * (x1 - x0), y)
                            })
                            .collect(),
                        icon,
                    )
                }
                Hit::Tool(Tool::Arrow) => Mark::Arrow(Point::from_xy(x0, y1), Point::from_xy(x1, y0), icon),
                Hit::Tool(Tool::Rect) => Mark::Rect(Point::from_xy(x0, y0), Point::from_xy(x1, y1), icon),
                Hit::Tool(Tool::Ellipse) => Mark::Ellipse(Point::from_xy(x0, y0), Point::from_xy(x1, y1), icon),
                _ => {
                    swatch(frame, r, current, false, s);
                    continue;
                }
            };
            draw::draw_mark(frame, &glyph, 2.0 * s, id, None);
        }

        let (Some(rect), Some(swatches)) = (self.palette_rect(), self.swatch_rects()) else {
            return;
        };
        panel(frame, rect, &bg, &edge, s);
        for (hit, r) in swatches {
            if let Hit::Swatch(i) = hit {
                if self.hover == Some(hit)
                    && i != self.color
                    && let Some(path) = draw::rounded(r, 6.0 * s)
                {
                    frame.fill_path(&path, &hovered, FillRule::Winding, id, None);
                }
                swatch(frame, r, draw::palette(i), i == self.color, s);
            }
        }
    }

    pub fn present(&mut self, pool: &mut SlotPool) -> Result<(), String> {
        let Some((w, h)) = self.size else {
            return Ok(());
        };
        if !self.buffers.is_empty() {
            self.resolve_pointer();
        }
        if let Mode::Shot { shot, .. } = &self.mode {
            if self.dimmed.is_none() && !self.buffers.is_empty() {
                let mut dimmed = vec![0; shot.data().len()];
                draw::dim_into(&mut dimmed, shot.data());
                self.dimmed = Some(dimmed);
            }
            if let Some(sel) = self.sel
                && (!self.marks.is_empty() || matches!(self.drag, Drag::Marking(_)))
            {
                self.ensure_mask(sel, w, h);
            }
        }
        let idx = match (0..self.buffers.len()).find(|&i| self.buffers[i].canvas(pool).is_some()) {
            Some(i) => i,
            None => {
                let (buffer, _) = pool
                    .create_buffer(w as i32, h as i32, w as i32 * 4, wl_shm::Format::Argb8888)
                    .map_err(|e| format!("create buffer: {e}"))?;
                self.buffers.push(buffer);
                self.buffers.len() - 1
            }
        };
        let buffer = &self.buffers[idx];
        let canvas = buffer.canvas(pool).ok_or("buffer busy")?;
        self.render(canvas, w, h);
        let surface = self.layer.wl_surface();
        buffer.attach_to(surface).map_err(|e| format!("attach: {e:?}"))?;
        surface.damage_buffer(0, 0, w as i32, h as i32);
        Ok(())
    }
}

fn clamp(p: Point, bounds: Option<Rect>) -> Point {
    match bounds {
        Some(b) => Point::from_xy(p.x.clamp(b.left(), b.right()), p.y.clamp(b.top(), b.bottom())),
        None => p,
    }
}

fn resize(orig: Sel, edges: Edges, p: Point, min: f32, max: (f32, f32)) -> Sel {
    let (mut x0, mut y0, mut x1, mut y1) = (orig.x, orig.y, orig.x + orig.w, orig.y + orig.h);
    let keep = |moving: f32, fixed: f32, limit: f32| {
        if (moving - fixed).abs() >= min {
            return moving;
        }
        let before = fixed - min;
        let after = fixed + min;
        if moving < fixed && before >= 0.0 || after > limit {
            before
        } else {
            after
        }
    };
    if edges.left {
        x0 = keep(p.x, x1, max.0);
    } else if edges.right {
        x1 = keep(p.x, x0, max.0);
    }
    if edges.top {
        y0 = keep(p.y, y1, max.1);
    } else if edges.bottom {
        y1 = keep(p.y, y0, max.1);
    }
    Sel::from_points(Point::from_xy(x0, y0), Point::from_xy(x1, y1))
}

fn panel(frame: &mut PixmapMut, r: Rect, bg: &Paint, edge: &Paint, s: f32) {
    let id = Transform::identity();
    if let Some(path) = draw::rounded(r, 8.0 * s) {
        frame.fill_path(&path, bg, FillRule::Winding, id, None);
    }
    let half = 0.5 * s;
    if let Some(path) = Rect::from_ltrb(r.left() + half, r.top() + half, r.right() - half, r.bottom() - half)
        .and_then(|inner| draw::rounded(inner, 7.5 * s))
    {
        let stroke = Stroke {
            width: 1.0 * s,
            ..Stroke::default()
        };
        frame.stroke_path(&path, edge, &stroke, id, None);
    }
}

fn copy_button(frame: &mut PixmapMut, r: Rect, hovered: bool, s: f32) {
    let id = Transform::identity();
    let fill = if hovered {
        draw::rgba(0xff, 0xd3, 0x3d, 255)
    } else {
        draw::rgba(0xf5, 0xc5, 0x18, 255)
    };
    if let Some(path) = draw::rounded(r, 6.0 * s) {
        frame.fill_path(&path, &draw::paint(fill), FillRule::Winding, id, None);
    }
    let (x, y, u) = (r.left(), r.top(), r.width() / 36.0);
    let check = Mark::Draw(
        vec![
            Point::from_xy(x + 11.0 * u, y + 18.5 * u),
            Point::from_xy(x + 16.0 * u, y + 23.5 * u),
            Point::from_xy(x + 25.0 * u, y + 13.0 * u),
        ],
        draw::rgba(0x14, 0x15, 0x18, 255),
    );
    draw::draw_mark(frame, &check, 2.5 * s, id, None);
}

fn swatch(frame: &mut PixmapMut, r: Rect, color: Color, selected: bool, s: f32) {
    let (cx, cy) = ((r.left() + r.right()) / 2.0, (r.top() + r.bottom()) / 2.0);
    let id = Transform::identity();
    if let Some(dot) = PathBuilder::from_circle(cx, cy, 8.0 * s) {
        frame.fill_path(&dot, &draw::paint(color), FillRule::Winding, id, None);
        let edge = Stroke {
            width: 1.5 * s,
            ..Stroke::default()
        };
        frame.stroke_path(&dot, &draw::paint(draw::rgba(255, 255, 255, 110)), &edge, id, None);
    }
    if selected && let Some(ring) = PathBuilder::from_circle(cx, cy, 12.5 * s) {
        let stroke = Stroke {
            width: 2.0 * s,
            ..Stroke::default()
        };
        frame.stroke_path(&ring, &draw::paint(Color::WHITE), &stroke, id, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sel(x: f32, y: f32, w: f32, h: f32) -> Sel {
        Sel { x, y, w, h }
    }

    #[test]
    fn resize_keeps_the_minimum_and_flips() {
        let orig = sel(100.0, 100.0, 200.0, 100.0);
        let right = Edges {
            right: true,
            ..Edges::default()
        };
        let max = (1920.0, 1080.0);
        assert_eq!(
            resize(orig, right, Point::from_xy(350.0, 0.0), 4.0, max),
            sel(100.0, 100.0, 250.0, 100.0)
        );
        assert_eq!(
            resize(orig, right, Point::from_xy(102.0, 0.0), 4.0, max),
            sel(100.0, 100.0, 4.0, 100.0)
        );
        assert_eq!(
            resize(orig, right, Point::from_xy(40.0, 0.0), 4.0, max),
            sel(40.0, 100.0, 60.0, 100.0)
        );
        let corner = Edges {
            left: true,
            top: true,
            ..Edges::default()
        };
        assert_eq!(
            resize(orig, corner, Point::from_xy(1.0, 199.0), 4.0, max),
            sel(1.0, 196.0, 299.0, 4.0)
        );
    }

    #[test]
    fn resize_near_the_screen_edge_grows_inward() {
        let orig = sel(1900.0, 100.0, 20.0, 50.0);
        let left = Edges {
            left: true,
            ..Edges::default()
        };
        assert_eq!(
            resize(orig, left, Point::from_xy(1919.0, 0.0), 4.0, (1920.0, 1080.0)),
            sel(1916.0, 100.0, 4.0, 50.0)
        );
    }

    #[test]
    fn clamp_keeps_points_inside_bounds() {
        let bounds = Rect::from_ltrb(10.0, 20.0, 110.0, 220.0);
        let p = clamp(Point::from_xy(-5.0, 500.0), bounds);
        assert_eq!((p.x, p.y), (10.0, 220.0));
        let p = clamp(Point::from_xy(-5.0, 500.0), None);
        assert_eq!((p.x, p.y), (-5.0, 500.0));
    }
}
