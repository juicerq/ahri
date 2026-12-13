use super::*;

pub(super) fn paint(c: [u8; 4]) -> tiny_skia::Paint<'static> {
    draw::paint(draw::rgba(c[0], c[1], c[2], c[3]))
}

pub(super) fn fill(pm: &mut PixmapMut, r: R, radius: f32, c: [u8; 4], t: Transform) {
    if r.w <= 0.0 || r.h <= 0.0 {
        return;
    }
    let path = if radius > 0.0 {
        draw::rounded(
            Rect::from_xywh(r.x, r.y, r.w, r.h).unwrap_or(Rect::from_xywh(0.0, 0.0, 1.0, 1.0).unwrap()),
            radius.min(r.w / 2.0).min(r.h / 2.0),
        )
    } else {
        Rect::from_xywh(r.x, r.y, r.w, r.h).map(PathBuilder::from_rect)
    };
    if let Some(p) = path {
        pm.fill_path(&p, &paint(c), FillRule::Winding, t, None);
    }
}

#[derive(Clone, Copy)]
pub(super) enum Align {
    Left,
    Center,
    Right,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn label(
    c: &mut Canvas,
    s: f32,
    x: f32,
    baseline: f32,
    size: f32,
    weight: Weight,
    color: [u8; 4],
    txt: &str,
    align: Align,
) -> f32 {
    let px = size * s;
    let tw = text::width(txt, px, weight);
    let x = x * s;
    let start = match align {
        Align::Left => x,
        Align::Center => x - tw / 2.0,
        Align::Right => x - tw,
    };
    text::draw(c, start.round(), (baseline * s).round(), px, weight, color, txt) / s
}

pub(super) const KEY_H: f32 = 16.0;
pub(super) const KEY_PAD: f32 = 5.0;

pub(super) fn keycap_width(txt: &str, s: f32) -> f32 {
    text::width(txt, 10.0 * s, Weight::Medium) / s + KEY_PAD * 2.0
}

pub(super) fn keycap_bg(pm: &mut PixmapMut, x: f32, y: f32, w: f32, on_yellow: bool, t: Transform) {
    let r = R::new(x, y, w, KEY_H);
    if on_yellow {
        fill(pm, r, 4.0, [0, 0, 0, 40], t);
    } else {
        fill(pm, r, 4.0, [0x3a, 0x3d, 0x46, 255], t);
        fill(pm, r.grow(-1.0, -1.0), 3.0, [0x2c, 0x2f, 0x37, 255], t);
    }
}

pub(super) fn keycap_text(c: &mut Canvas, s: f32, x: f32, y: f32, txt: &str, on_yellow: bool, dim: bool) {
    let color = match (on_yellow, dim) {
        (true, false) => INK,
        (true, true) => [0x14, 0x15, 0x18, 90],
        (false, false) => [0xd7, 0xd9, 0xde, 255],
        (false, true) => [0xd7, 0xd9, 0xde, 80],
    };
    label(
        c,
        s,
        x + KEY_PAD,
        y + 11.5,
        10.0,
        Weight::Medium,
        color,
        txt,
        Align::Left,
    );
}

pub(super) fn wave(pm: &mut PixmapMut, area: R, peaks: Option<&[f32]>, on: bool, kept: (f32, f32), t: Transform) {
    let step = 4.0;
    let n = (area.w / step).floor() as usize;
    let mid = area.y + area.h / 2.0;
    let color = match (peaks.is_some(), on) {
        (false, _) => SWITCH_OFF,
        (true, true) => WAVE_ON,
        (true, false) => WAVE_OFF,
    };
    let mut inside = PathBuilder::new();
    let mut outside = PathBuilder::new();
    for i in 0..n {
        let amp = peaks.map_or(0.0, |p| {
            let a = i * WAVE_BUCKETS / n;
            let b = ((i + 1) * WAVE_BUCKETS / n).max(a + 1).min(p.len());
            p[a.min(p.len())..b].iter().copied().fold(0.0, f32::max)
        });
        let bh = (loudness(amp) * area.h).clamp(1.5, area.h);
        let x = area.x + i as f32 * step + 0.8;
        let frac = (i as f32 + 0.5) / n as f32;
        let pb = if frac >= kept.0 && frac <= kept.1 {
            &mut inside
        } else {
            &mut outside
        };
        if let Some(r) = Rect::from_xywh(x, mid - bh / 2.0, 2.4, bh) {
            pb.push_rect(r);
        }
    }
    if let Some(p) = inside.finish() {
        pm.fill_path(&p, &paint(color), FillRule::Winding, t, None);
    }
    if let Some(p) = outside.finish() {
        pm.fill_path(&p, &paint(SWITCH_OFF), FillRule::Winding, t, None);
    }
}

pub(super) fn speaker(pm: &mut PixmapMut, x: f32, y: f32, c: [u8; 4], t: Transform) {
    let mut body = PathBuilder::new();
    body.move_to(x + 1.0, y + 5.0);
    body.line_to(x + 4.0, y + 5.0);
    body.line_to(x + 7.5, y + 2.0);
    body.line_to(x + 7.5, y + 14.0);
    body.line_to(x + 4.0, y + 11.0);
    body.line_to(x + 1.0, y + 11.0);
    body.close();
    if let Some(p) = body.finish() {
        pm.fill_path(&p, &paint(c), FillRule::Winding, t, None);
    }
    let stroke = Stroke {
        width: 1.4,
        line_cap: tiny_skia::LineCap::Round,
        ..Stroke::default()
    };
    for (r, k) in [(3.0, 0.75), (6.0, 0.8)] {
        let mut arc = PathBuilder::new();
        let (cx, cy) = (x + 8.0, y + 8.0);
        let a = std::f32::consts::FRAC_PI_4 * k * 1.2;
        arc.move_to(cx + r * (-a).cos(), cy + r * (-a).sin());
        arc.quad_to(cx + r / a.cos(), cy, cx + r * a.cos(), cy + r * a.sin());
        if let Some(p) = arc.finish() {
            pm.stroke_path(&p, &paint(c), &stroke, t, None);
        }
    }
}

pub(super) fn mic(pm: &mut PixmapMut, x: f32, y: f32, c: [u8; 4], t: Transform) {
    fill(pm, R::new(x + 5.0, y + 1.0, 6.0, 9.0), 3.0, c, t);
    let stroke = Stroke {
        width: 1.4,
        line_cap: tiny_skia::LineCap::Round,
        ..Stroke::default()
    };
    let mut pb = PathBuilder::new();
    pb.move_to(x + 2.5, y + 7.0);
    pb.cubic_to(x + 2.5, y + 13.0, x + 13.5, y + 13.0, x + 13.5, y + 7.0);
    pb.move_to(x + 8.0, y + 12.0);
    pb.line_to(x + 8.0, y + 15.0);
    if let Some(p) = pb.finish() {
        pm.stroke_path(&p, &paint(c), &stroke, t, None);
    }
}

pub(super) fn chrome(lay: &Layout, s: f32, px: (u32, u32)) -> Result<Pixmap, String> {
    let mut chrome = Pixmap::new(px.0, px.1).ok_or_else(|| format!("panel {px:?}"))?;
    shadow(chrome.data_mut(), px, lay.panel, s);
    let mut pm = chrome.as_mut();
    let t = Transform::from_scale(s, s);
    fill(&mut pm, lay.panel, 12.0, PANEL, t);
    if let Some(p) = lay
        .panel
        .grow(-0.5, -0.5)
        .scaled(1.0)
        .and_then(|r| draw::rounded(r, 11.5))
    {
        let stroke = Stroke {
            width: 1.0,
            ..Stroke::default()
        };
        pm.stroke_path(&p, &paint(BORDER), &stroke, t, None);
    }
    fill(
        &mut pm,
        R::new(lay.panel.x + 1.0, lay.panel.y + HEADER, lay.panel.w - 2.0, 1.0),
        0.0,
        BORDER,
        t,
    );
    fill(&mut pm, lay.video_box, VIDEO_RADIUS, SCREEN, t);
    Ok(chrome)
}

pub(super) fn shadow(data: &mut [u8], px: (u32, u32), panel: R, s: f32) {
    let (hw, hh) = (panel.w / 2.0, panel.h / 2.0);
    let (cx, cy) = (panel.x + hw, panel.y + hh + 6.0);
    let radius = 12.0;
    let spread = MARGIN - 4.0;
    let stride = px.0 as usize * 4;
    for (y, row) in data.chunks_exact_mut(stride).enumerate() {
        let qy = ((y as f32 + 0.5) / s - cy).abs() - hh + radius;
        for (x, d) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let qx = ((x as f32 + 0.5) / s - cx).abs() - hw + radius;
            let dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
            let k = 1.0 - (dist / spread).clamp(0.0, 1.0);
            d[3] = (k * k * 110.0) as u8;
        }
    }
}

pub(super) fn loudness(peak: f32) -> f32 {
    if peak <= 0.0 {
        return 0.0;
    }
    ((20.0 * peak.log10() + 48.0) / 48.0).clamp(0.0, 1.0)
}

pub(super) fn corner_coverage(radius: f32) -> Vec<u8> {
    let r = radius.ceil().max(1.0) as usize;
    let mut out = vec![255u8; r * r];
    for j in 0..r {
        for i in 0..r {
            let dx = radius - (i as f32 + 0.5);
            let dy = radius - (j as f32 + 0.5);
            if dx <= 0.0 || dy <= 0.0 {
                continue;
            }
            let d = (dx * dx + dy * dy).sqrt();
            out[j * r + i] = ((radius - d + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
        }
    }
    out
}
