use std::collections::HashMap;
use std::io::Read;
use std::sync::mpsc;
use std::thread::JoinHandle;

use tiny_skia::{BlendMode, IntRect, IntSize, Pixmap, PixmapPaint, Transform};
use zbus::{Connection, Fd, OwnedVariant, Variant};

use crate::draw;

const FORMAT_RGB32: u32 = 4;
const FORMAT_ARGB32: u32 = 5;
const FORMAT_ARGB32_PREMULTIPLIED: u32 = 6;
const FORMAT_RGBX8888: u32 = 16;
const FORMAT_RGBA8888: u32 = 17;
const FORMAT_RGBA8888_PREMULTIPLIED: u32 = 18;

type Grabbed = Result<(Pixmap, Option<String>), String>;

pub struct Shot {
    pub image: Pixmap,
    pub bare: Bare,
    pub screen: Option<String>,
}

pub struct Bare {
    thread: JoinHandle<Grabbed>,
    screen: Option<String>,
}

pub struct Patch {
    pub x: i32,
    pub y: i32,
    pub pixels: Pixmap,
}

pub fn capture(conn: &Connection, name: Option<&str>) -> Result<Shot, String> {
    let (replied, reply) = mpsc::channel();
    let thread = {
        let (conn, name) = (conn.clone(), name.map(String::from));
        std::thread::spawn(move || {
            let pending = request(&conn, name.as_deref(), false);
            let _ = replied.send(());
            pending?.read()
        })
    };
    let (image, screen) = request(conn, name, true)?.read()?;
    let _ = reply.recv();
    let bare = Bare {
        thread,
        screen: screen.clone(),
    };
    Ok(Shot { image, bare, screen })
}

impl Bare {
    pub fn patch(self, image: &Pixmap) -> Option<Patch> {
        match self.thread.join() {
            Ok(Ok((bare, screen))) if screen == self.screen => difference(image, &bare),
            Ok(Err(e)) => {
                eprintln!("ahri: capture without pointer failed: {e}");
                None
            }
            _ => None,
        }
    }
}

impl Patch {
    pub fn swap(&mut self, image: &mut Pixmap) -> bool {
        let rect = IntRect::from_xywh(self.x, self.y, self.pixels.width(), self.pixels.height());
        let Some(current) = rect.and_then(|r| image.clone_rect(r)) else {
            return false;
        };
        let paint = PixmapPaint {
            blend_mode: BlendMode::Source,
            ..PixmapPaint::default()
        };
        image.draw_pixmap(
            self.x,
            self.y,
            self.pixels.as_ref(),
            &paint,
            Transform::identity(),
            None,
        );
        self.pixels = current;
        true
    }
}

fn difference(with: &Pixmap, without: &Pixmap) -> Option<Patch> {
    if with.width() != without.width() || with.height() != without.height() {
        return None;
    }
    let row = with.width() as usize * 4;
    let rows = |y: usize| (&with.data()[y * row..][..row], &without.data()[y * row..][..row]);
    let differs = |y: &usize| {
        let (a, b) = rows(*y);
        a != b
    };
    let height = with.height() as usize;
    let top = (0..height).find(differs)?;
    let bottom = (top..height).rfind(differs)?;
    let (mut left, mut right) = (row, 0);
    for y in top..=bottom {
        let (a, b) = rows(y);
        if let Some(i) = a.iter().zip(b).position(|(p, q)| p != q) {
            left = left.min(i / 4);
        }
        if let Some(i) = a.iter().zip(b).rposition(|(p, q)| p != q) {
            right = right.max(i / 4);
        }
    }
    let rect = IntRect::from_xywh(
        left as i32,
        top as i32,
        (right - left + 1) as u32,
        (bottom - top + 1) as u32,
    )?;
    Some(Patch {
        x: rect.x(),
        y: rect.y(),
        pixels: without.clone_rect(rect)?,
    })
}

struct Pending {
    meta: HashMap<String, OwnedVariant>,
    reader: JoinHandle<std::io::Result<Vec<u8>>>,
    name: Option<String>,
}

fn request(conn: &Connection, name: Option<&str>, pointer: bool) -> Result<Pending, String> {
    let (mut read_end, write_end) = std::io::pipe().map_err(|e| format!("pipe: {e}"))?;

    let reader = std::thread::spawn(move || {
        let mut data = Vec::with_capacity(1920 * 1080 * 4);
        read_end.read_to_end(&mut data).map(|_| data)
    });

    let mut options: HashMap<&str, Variant> = HashMap::new();
    options.insert("include-cursor", Variant::from(pointer));
    options.insert("native-resolution", Variant::from(true));

    let (dest, path, iface) = (
        Some("org.kde.KWin"),
        "/org/kde/KWin/ScreenShot2",
        Some("org.kde.KWin.ScreenShot2"),
    );
    let fd = Fd::from(&write_end);
    let reply = match name {
        Some(name) => zbus::block_on(conn.call_method(dest, path, iface, "CaptureScreen", &(name, options, fd))),
        None => zbus::block_on(conn.call_method(dest, path, iface, "CaptureActiveScreen", &(options, fd))),
    };
    drop(write_end);

    let reply = reply.map_err(|e| format!("KWin ScreenShot2: {e}"))?;
    let meta = reply.body().deserialize().map_err(|e| format!("KWin reply: {e}"))?;
    Ok(Pending {
        meta,
        reader,
        name: name.map(String::from),
    })
}

impl Pending {
    fn read(self) -> Grabbed {
        let data = self
            .reader
            .join()
            .map_err(|_| "reader thread panicked".to_string())?
            .map_err(|e| format!("pipe read: {e}"))?;

        let get = |key: &str| -> Result<u32, String> {
            self.meta
                .get(key)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| format!("KWin reply missing {key}"))
        };
        let width = get("width")?;
        let height = get("height")?;
        let stride = get("stride")? as usize;
        let format = get("format")?;
        let screen = self
            .meta
            .get("screen")
            .and_then(|v| String::try_from(v.clone()).ok())
            .or(self.name);

        Ok((to_pixmap(data, width, height, stride, format)?, screen))
    }
}

fn to_pixmap(mut data: Vec<u8>, width: u32, height: u32, stride: usize, format: u32) -> Result<Pixmap, String> {
    let row_bytes = width as usize * 4;
    let rows = height as usize;
    if rows == 0 || stride < row_bytes || data.len() < stride * (rows - 1) + row_bytes {
        return Err(format!(
            "short image data: {} bytes for {width}x{height} stride {stride}",
            data.len()
        ));
    }

    let bgra = match format {
        FORMAT_RGB32 | FORMAT_ARGB32 | FORMAT_ARGB32_PREMULTIPLIED => true,
        FORMAT_RGBX8888 | FORMAT_RGBA8888 | FORMAT_RGBA8888_PREMULTIPLIED => false,
        other => return Err(format!("unsupported image format {other}")),
    };

    if stride != row_bytes {
        for row in 1..rows {
            data.copy_within(row * stride..row * stride + row_bytes, row * row_bytes);
        }
    }
    data.truncate(row_bytes * rows);
    if !bgra {
        draw::swap_rb(&mut data);
    }
    draw::make_opaque(&mut data);

    let size = IntSize::from_wh(width, height).ok_or("empty screenshot")?;
    Pixmap::from_vec(data, size).ok_or_else(|| "invalid pixmap".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(seed: u8) -> Pixmap {
        let mut pixmap = Pixmap::new(40, 30).unwrap();
        for (i, px) in pixmap.data_mut().chunks_mut(4).enumerate() {
            px.copy_from_slice(&[(i as u8).wrapping_mul(7), seed, (i / 40) as u8, 255]);
        }
        pixmap
    }

    #[test]
    fn pointer_hides_and_comes_back_exactly() {
        let without = image(10);
        let mut with = without.clone();
        for y in 12..20 {
            for x in 5..9 {
                let i = (y * 40 + x) * 4;
                with.data_mut()[i..i + 4].copy_from_slice(&[0, 0, 0, 255]);
            }
        }
        let original = with.clone();
        let mut patch = difference(&with, &without).unwrap();
        assert_eq!(
            (patch.x, patch.y, patch.pixels.width(), patch.pixels.height()),
            (5, 12, 4, 8)
        );
        assert!(patch.swap(&mut with));
        assert_eq!(with.data(), without.data());
        assert!(patch.swap(&mut with));
        assert_eq!(with.data(), original.data());
    }

    #[test]
    fn no_patch_when_the_pointer_is_missing() {
        assert!(difference(&image(1), &image(1)).is_none());
        assert!(difference(&image(1), &Pixmap::new(10, 10).unwrap()).is_none());
    }
}
