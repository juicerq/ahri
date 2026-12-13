use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Mask, Paint, PathBuilder, Pixmap, PixmapMut, Point, Rect, Stroke, Transform,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Draw,
    Arrow,
    Rect,
    Ellipse,
}

#[derive(Debug, Clone)]
pub enum Mark {
    Draw(Vec<Point>, Color),
    Arrow(Point, Point, Color),
    Rect(Point, Point, Color),
    Ellipse(Point, Point, Color),
}

impl Mark {
    pub fn visible(&self) -> bool {
        match self {
            Mark::Draw(points, _) => !points.is_empty(),
            Mark::Arrow(a, b, _) => (b.x - a.x).hypot(b.y - a.y) >= 1.0,
            Mark::Rect(a, b, _) | Mark::Ellipse(a, b, _) => (b.x - a.x).abs() >= 1.0 && (b.y - a.y).abs() >= 1.0,
        }
    }
}

pub const PALETTE: [(u8, u8, u8); 6] = [
    (235, 40, 40),
    (250, 204, 21),
    (34, 197, 94),
    (59, 130, 246),
    (255, 255, 255),
    (17, 17, 17),
];

pub const DIM: u32 = 140;

pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::from_rgba8(b, g, r, a)
}

pub fn palette(i: usize) -> Color {
    let (r, g, b) = PALETTE[i % PALETTE.len()];
    rgba(r, g, b, 255)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sel {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Sel {
    pub fn from_points(a: Point, b: Point) -> Self {
        Self {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            w: (a.x - b.x).abs(),
            h: (a.y - b.y).abs(),
        }
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x <= self.x + self.w && p.y >= self.y && p.y <= self.y + self.h
    }

    pub fn rect(&self) -> Option<Rect> {
        Rect::from_xywh(self.x, self.y, self.w, self.h)
    }

    pub fn snapped(&self, max_w: u32, max_h: u32) -> (u32, u32, u32, u32) {
        let x0 = self.x.round().clamp(0.0, max_w as f32) as u32;
        let y0 = self.y.round().clamp(0.0, max_h as f32) as u32;
        let x1 = (self.x + self.w).round().clamp(0.0, max_w as f32) as u32;
        let y1 = (self.y + self.h).round().clamp(0.0, max_h as f32) as u32;
        (x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
    }
}

pub fn frame_white() -> Color {
    Color::WHITE
}

pub fn frame_red() -> Color {
    rgba(255, 80, 80, 255)
}

pub fn paint(color: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(color);
    p.anti_alias = true;
    p
}

pub fn draw_mark(canvas: &mut PixmapMut, mark: &Mark, width: f32, transform: Transform, mask: Option<&Mask>) {
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let color = match mark {
        Mark::Draw(_, c) | Mark::Arrow(_, _, c) | Mark::Rect(_, _, c) | Mark::Ellipse(_, _, c) => *c,
    };
    let p = paint(color);
    match mark {
        Mark::Draw(points, _) => {
            let Some(first) = points.first() else { return };
            if points.len() == 1 {
                let r = width / 2.0;
                if let Some(path) = PathBuilder::from_circle(first.x, first.y, r) {
                    canvas.fill_path(&path, &p, FillRule::Winding, transform, mask);
                }
                return;
            }
            let mut pb = PathBuilder::new();
            pb.move_to(first.x, first.y);
            for pt in &points[1..] {
                pb.line_to(pt.x, pt.y);
            }
            if let Some(path) = pb.finish() {
                canvas.stroke_path(&path, &p, &stroke, transform, mask);
            }
        }
        Mark::Arrow(a, b, _) => {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len = (dx * dx + dy * dy).sqrt();
            if len < 1.0 {
                return;
            }
            let (ux, uy) = (dx / len, dy / len);
            let head_len = (width * 4.5).min(len);
            let head_half = width * 2.5;
            let base = Point::from_xy(b.x - ux * head_len, b.y - uy * head_len);

            let mut shaft = PathBuilder::new();
            shaft.move_to(a.x, a.y);
            shaft.line_to(base.x + ux * width * 0.5, base.y + uy * width * 0.5);
            if let Some(path) = shaft.finish() {
                canvas.stroke_path(&path, &p, &stroke, transform, mask);
            }

            let mut head = PathBuilder::new();
            head.move_to(b.x, b.y);
            head.line_to(base.x - uy * head_half, base.y + ux * head_half);
            head.line_to(base.x + uy * head_half, base.y - ux * head_half);
            head.close();
            if let Some(path) = head.finish() {
                let head_stroke = Stroke {
                    width: width * 0.5,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                canvas.fill_path(&path, &p, FillRule::Winding, transform, mask);
                canvas.stroke_path(&path, &p, &head_stroke, transform, mask);
            }
        }
        Mark::Rect(a, b, _) => {
            if let Some(rect) = Sel::from_points(*a, *b).rect() {
                let square = Stroke {
                    line_join: LineJoin::Miter,
                    ..stroke.clone()
                };
                canvas.stroke_path(&PathBuilder::from_rect(rect), &p, &square, transform, mask);
            }
        }
        Mark::Ellipse(a, b, _) => {
            if let Some(path) = Sel::from_points(*a, *b).rect().and_then(PathBuilder::from_oval) {
                canvas.stroke_path(&path, &p, &stroke, transform, mask);
            }
        }
    }
}

pub fn snap_angle(start: Point, p: Point) -> Point {
    let (dx, dy) = (p.x - start.x, p.y - start.y);
    let len = dx.hypot(dy);
    let step = std::f32::consts::FRAC_PI_4;
    let angle = (dy.atan2(dx) / step).round() * step;
    Point::from_xy(start.x + len * angle.cos(), start.y + len * angle.sin())
}

pub fn squared(start: Point, p: Point) -> Point {
    let (dx, dy) = (p.x - start.x, p.y - start.y);
    let side = dx.abs().max(dy.abs());
    Point::from_xy(start.x + side.copysign(dx), start.y + side.copysign(dy))
}

pub fn fit(start: Point, end: Point, bounds: Rect) -> Point {
    let (dx, dy) = (end.x - start.x, end.y - start.y);
    let reach = |d: f32, from: f32, lo: f32, hi: f32| {
        if d > 0.0 {
            (hi - from) / d
        } else if d < 0.0 {
            (lo - from) / d
        } else {
            1.0
        }
    };
    let t = reach(dx, start.x, bounds.left(), bounds.right())
        .min(reach(dy, start.y, bounds.top(), bounds.bottom()))
        .clamp(0.0, 1.0);
    Point::from_xy(start.x + dx * t, start.y + dy * t)
}

pub fn dim_into(dst: &mut [u8], src: &[u8]) {
    let (dst_blocks, dst_tail) = dst.as_chunks_mut::<64>();
    let (src_blocks, src_tail) = src.as_chunks::<64>();
    for (d, s) in dst_blocks.iter_mut().zip(src_blocks) {
        for o in (0..64).step_by(4) {
            d[o..o + 4].copy_from_slice(&dim_pixel([s[o], s[o + 1], s[o + 2], s[o + 3]]));
        }
    }
    for (d, s) in dst_tail
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src_tail.as_chunks::<4>().0)
    {
        *d = dim_pixel(*s);
    }
}

#[inline(always)]
fn dim_pixel(px: [u8; 4]) -> [u8; 4] {
    let p = u32::from_le_bytes(px);
    let rb = (((p & 0x00ff_00ff) * DIM) >> 8) & 0x00ff_00ff;
    let g = (((p & 0x0000_ff00) * DIM) >> 8) & 0x0000_ff00;
    (rb | g | (p & 0xff00_0000)).to_le_bytes()
}

pub fn fill_solid(dst: &mut [u8], px: [u8; 4]) {
    for d in dst.as_chunks_mut::<4>().0 {
        *d = px;
    }
}

pub fn copy_rect(dst: &mut [u8], src: &[u8], width: u32, (x, y, w, h): (u32, u32, u32, u32)) {
    let stride = width as usize * 4;
    let (start, len) = (x as usize * 4, w as usize * 4);
    for row in y as usize..(y + h) as usize {
        let off = row * stride + start;
        dst[off..off + len].copy_from_slice(&src[off..off + len]);
    }
}

pub fn swap_rb(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        let p = u32::from_le_bytes(*px);
        *px = ((p & 0xff00_ff00) | ((p >> 16) & 0xff) | ((p & 0xff) << 16)).to_le_bytes();
    }
}

pub fn make_opaque(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        *px = (u32::from_le_bytes(*px) | 0xff00_0000).to_le_bytes();
    }
}

pub fn selection_frame(canvas: &mut PixmapMut, sel: &Sel, gap: f32, color: Color, scale: f32) {
    let line_w = scale.round().max(1.0);
    let corner_w = (3.0 * scale).round();
    let len = 14.0 * scale;
    let radius = 4.0 * scale;
    let g = (gap * scale).round();

    let mut line_color = color;
    line_color.set_alpha(0.7);
    let stroke = Stroke {
        width: line_w,
        ..Stroke::default()
    };
    for (offset, paint) in [
        (g + line_w * 1.5, self::paint(Color::from_rgba8(0, 0, 0, 90))),
        (g + line_w / 2.0, self::paint(line_color)),
    ] {
        if let Some(rect) = Rect::from_xywh(
            sel.x - offset,
            sel.y - offset,
            sel.w + offset * 2.0,
            sel.h + offset * 2.0,
        ) {
            canvas.stroke_path(
                &PathBuilder::from_rect(rect),
                &paint,
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    let o = g + corner_w / 2.0;
    let (x0, y0, x1, y1) = (sel.x - o, sel.y - o, sel.x + sel.w + o, sel.y + sel.h + o);
    let len = len.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0);
    let r = radius.min(len);
    let k = r * 0.5523;
    let mut pb = PathBuilder::new();
    for (cx, cy, sx, sy) in [
        (x0, y0, 1.0, 1.0),
        (x1, y0, -1.0, 1.0),
        (x0, y1, 1.0, -1.0),
        (x1, y1, -1.0, -1.0),
    ] {
        pb.move_to(cx, cy + sy * len);
        pb.line_to(cx, cy + sy * r);
        pb.cubic_to(cx, cy + sy * (r - k), cx + sx * (r - k), cy, cx + sx * r, cy);
        pb.line_to(cx + sx * len, cy);
    }
    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width: corner_w,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        canvas.stroke_path(&path, &paint(color), &stroke, Transform::identity(), None);
    }
}

pub fn record_ring(canvas: &mut PixmapMut, sel: &Sel, gap: f32, scale: f32, stopping: bool) {
    let px = scale.round().max(1.0);
    let g = (gap * scale).round();
    let core = if stopping {
        rgba(170, 172, 178, 255)
    } else {
        frame_red()
    };
    for (inset, width, color) in [
        (g + px * 3.5, px, rgba(0, 0, 0, 150)),
        (g + px * 2.5, px, rgba(255, 255, 255, 220)),
        (g + px, px * 2.0, core),
    ] {
        if let Some(rect) = Rect::from_xywh(sel.x - inset, sel.y - inset, sel.w + inset * 2.0, sel.h + inset * 2.0) {
            let stroke = Stroke {
                width,
                ..Stroke::default()
            };
            canvas.stroke_path(
                &PathBuilder::from_rect(rect),
                &paint(color),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }
}

pub fn rounded(r: Rect, radius: f32) -> Option<tiny_skia::Path> {
    let (x, y, w, h) = (r.x(), r.y(), r.width(), r.height());
    let k = radius * 0.5523;
    let mut pb = PathBuilder::new();
    pb.move_to(x + radius, y);
    pb.line_to(x + w - radius, y);
    pb.cubic_to(x + w - radius + k, y, x + w, y + radius - k, x + w, y + radius);
    pb.line_to(x + w, y + h - radius);
    pb.cubic_to(
        x + w,
        y + h - radius + k,
        x + w - radius + k,
        y + h,
        x + w - radius,
        y + h,
    );
    pb.line_to(x + radius, y + h);
    pb.cubic_to(x + radius - k, y + h, x, y + h - radius + k, x, y + h - radius);
    pb.line_to(x, y + radius);
    pb.cubic_to(x, y + radius - k, x + radius - k, y, x + radius, y);
    pb.close();
    pb.finish()
}

pub fn encode_png(pixmap: &Pixmap) -> Result<Vec<u8>, String> {
    let mut rgba = pixmap.data().to_vec();
    swap_rb(&mut rgba);
    let mut out = Vec::with_capacity(pixmap.data().len() / 3);
    {
        let mut enc = png::Encoder::new(&mut out, pixmap.width(), pixmap.height());
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(mark: &Mark) -> Pixmap {
        let mut pixmap = Pixmap::new(100, 100).unwrap();
        draw_mark(&mut pixmap.as_mut(), mark, 4.0, Transform::identity(), None);
        pixmap
    }

    fn painted(pixmap: &Pixmap, x: u32, y: u32) -> bool {
        pixmap.pixel(x, y).unwrap().alpha() > 0
    }

    #[test]
    fn squared_uses_longest_side_in_drag_direction() {
        let start = Point::from_xy(50.0, 50.0);
        for (p, expected) in [
            ((80.0, 60.0), (80.0, 80.0)),
            ((20.0, 60.0), (20.0, 80.0)),
            ((60.0, 20.0), (80.0, 20.0)),
            ((40.0, 45.0), (40.0, 40.0)),
        ] {
            let end = squared(start, Point::from_xy(p.0, p.1));
            assert_eq!((end.x, end.y), expected);
        }
    }

    #[test]
    fn rect_is_outline_from_either_drag_direction() {
        let (a, b) = (Point::from_xy(20.0, 30.0), Point::from_xy(80.0, 70.0));
        for mark in [Mark::Rect(a, b, palette(0)), Mark::Rect(b, a, palette(0))] {
            let pixmap = rendered(&mark);
            assert!(painted(&pixmap, 20, 50));
            assert!(painted(&pixmap, 80, 50));
            assert!(painted(&pixmap, 50, 30));
            assert!(painted(&pixmap, 50, 70));
            assert!(!painted(&pixmap, 50, 50));
            assert!(!painted(&pixmap, 10, 50));
        }
    }

    #[test]
    fn ellipse_touches_box_sides_and_skips_corners() {
        let mark = Mark::Ellipse(Point::from_xy(20.0, 30.0), Point::from_xy(80.0, 70.0), palette(0));
        let pixmap = rendered(&mark);
        assert!(painted(&pixmap, 20, 50));
        assert!(painted(&pixmap, 80, 50));
        assert!(painted(&pixmap, 50, 30));
        assert!(painted(&pixmap, 50, 70));
        assert!(!painted(&pixmap, 50, 50));
        assert!(!painted(&pixmap, 20, 30));
        assert!(!painted(&pixmap, 80, 70));
    }

    #[test]
    fn fit_shortens_along_the_ray_to_stay_inside() {
        let bounds = Rect::from_ltrb(10.0, 10.0, 90.0, 90.0).unwrap();
        let start = Point::from_xy(50.0, 50.0);
        let end = fit(start, Point::from_xy(130.0, 90.0), bounds);
        assert_eq!((end.x, end.y), (90.0, 70.0));
        let end = fit(start, Point::from_xy(20.0, 20.0), bounds);
        assert_eq!((end.x, end.y), (20.0, 20.0));
        let end = fit(start, squared(start, Point::from_xy(0.0, 70.0)), bounds);
        assert_eq!((end.x, end.y), (10.0, 90.0));
    }

    #[test]
    fn snap_angle_locks_to_45_degrees() {
        let start = Point::from_xy(0.0, 0.0);
        let end = snap_angle(start, Point::from_xy(100.0, 10.0));
        assert!((end.x - 100.5).abs() < 0.01 && end.y.abs() < 0.01);
        let end = snap_angle(start, Point::from_xy(60.0, 50.0));
        assert!((end.x - end.y).abs() < 0.01);
    }

    #[test]
    fn tiny_marks_are_not_kept() {
        let (a, c) = (Point::from_xy(10.0, 10.0), palette(0));
        assert!(!Mark::Arrow(a, Point::from_xy(10.5, 10.0), c).visible());
        assert!(!Mark::Rect(a, Point::from_xy(40.0, 10.5), c).visible());
        assert!(Mark::Rect(a, Point::from_xy(40.0, 30.0), c).visible());
        assert!(Mark::Draw(vec![a], c).visible());
    }

    #[test]
    fn rect_corners_are_square() {
        let pixmap = rendered(&Mark::Rect(
            Point::from_xy(20.0, 20.0),
            Point::from_xy(80.0, 80.0),
            palette(0),
        ));
        for (x, y) in [(18, 18), (81, 18), (18, 81), (81, 81)] {
            assert_eq!(pixmap.pixel(x, y).unwrap().alpha(), 255, "corner {x},{y}");
        }
    }

    #[test]
    fn record_ring_stays_outside_the_recorded_area() {
        let mut pixmap = Pixmap::new(120, 120).unwrap();
        let sel = Sel {
            x: 30.0,
            y: 30.0,
            w: 60.0,
            h: 60.0,
        };
        record_ring(&mut pixmap.as_mut(), &sel, 4.0, 1.0, false);
        for i in 30..90 {
            for j in [30, 60, 89] {
                assert_eq!(pixmap.pixel(i, j).unwrap().alpha(), 0);
                assert_eq!(pixmap.pixel(j, i).unwrap().alpha(), 0);
            }
        }
        for d in 26..30 {
            assert_eq!(pixmap.pixel(d, 60).unwrap().alpha(), 0);
        }
        for d in 22..26 {
            assert!(painted(&pixmap, d, 60), "x={d}");
        }
    }

    #[test]
    fn selection_outline_is_whole_pixels_at_fractional_scale() {
        let mut pixmap = Pixmap::new(100, 100).unwrap();
        let sel = Sel {
            x: 40.0,
            y: 40.0,
            w: 30.0,
            h: 30.0,
        };
        selection_frame(&mut pixmap.as_mut(), &sel, 0.0, Color::WHITE, 1.5);
        let row: Vec<u8> = (34..40).map(|x| pixmap.pixel(x, 55).unwrap().alpha()).collect();
        assert!(row.iter().all(|&a| a == 0 || a >= 90), "{row:?}");
        assert_eq!(pixmap.pixel(40, 55).unwrap().alpha(), 0);
    }
}
