use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::Msg;

pub const WAVE_BUCKETS: usize = 240;
pub const PREVIEW_FPS: f32 = 60.0;
pub const RECORD_FPS: u32 = 120;
pub const FPS: [u32; 3] = [30, 60, 120];
const WAVE_RATE: usize = 8000;
const TRACKS: usize = 2;
const MIC: usize = 1;
const DENOISE: &str = "highpass=f=80,afftdn=nr=12:nf=-35";
const LIGHT_CAP: f32 = 2_500_000.0;
const MINIMAL_CAP: f32 = 900_000.0;
const MINIMAL_WIDTH: u32 = 1280;
const REENCODE: f32 = 0.9;

pub enum Event {
    Frame {
        id: u64,
        index: u32,
        data: Vec<u8>,
    },
    Ended {
        id: u64,
        failed: bool,
    },
    Wave {
        review: u64,
        track: usize,
        peaks: Option<Vec<f32>>,
    },
    Probed {
        review: u64,
        secs: Option<f32>,
        fps: Option<f32>,
        size: Option<(u32, u32)>,
    },
    Progress {
        id: u64,
        done: f32,
    },
    Exported {
        id: u64,
        result: Result<u64, String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Original,
    Light,
    Minimal,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Original, Quality::Light, Quality::Minimal];

    pub fn label(self) -> &'static str {
        match self {
            Quality::Original => "Original",
            Quality::Light => "Leve",
            Quality::Minimal => "Mínima",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub tracks: Vec<bool>,
    pub quality: Quality,
    pub fps: u32,
    pub from: f32,
    pub to: f32,
}

pub struct Source {
    pub path: PathBuf,
    pub duration: f32,
    pub bytes: u64,
    pub fps: f32,
    pub width: u32,
    pub calibration: f32,
}

impl Source {
    fn video_bps(&self) -> f32 {
        let total = self.bytes as f32 * 8.0 / self.duration.max(0.1);
        (total - 220_000.0).max(60_000.0) * self.calibration
    }

    pub fn calibrate(&mut self, s: &Settings, size: u64) {
        if s.quality != Quality::Original {
            return;
        }
        let secs = (s.to.min(self.duration) - s.from).max(0.1);
        let audio = if s.tracks.iter().any(|&t| t) {
            Self::audio_bps(s.quality) as f32
        } else {
            0.0
        };
        let observed = (size as f32 * 8.0 / secs - audio).max(1.0);
        let predicted = self.target_bps(s).max(1.0);
        self.calibration = (self.calibration * observed / predicted).clamp(0.02, 50.0);
    }

    pub fn trimmed(&self, from: f32, to: f32) -> bool {
        from > 0.001 || to < self.duration - 0.001
    }

    pub fn reduces_fps(&self, fps: u32) -> bool {
        (fps as f32) < self.fps * 0.95
    }

    fn copies(&self, s: &Settings) -> bool {
        s.quality == Quality::Original && !self.trimmed(s.from, s.to) && !self.reduces_fps(s.fps)
    }

    fn target_bps(&self, s: &Settings) -> f32 {
        let bps = self.video_bps();
        if self.copies(s) {
            return bps;
        }
        let src = self.fps.max(1.0);
        let frames = ((s.fps as f32).min(src) / src).powf(0.7);
        let shrink = (MINIMAL_WIDTH as f32 / self.width.max(1) as f32).min(1.0).powf(1.5);
        match s.quality {
            Quality::Original => bps * REENCODE * frames,
            Quality::Light => (bps * 0.6 * frames).min(LIGHT_CAP),
            Quality::Minimal => (bps * 0.3 * frames * shrink).min(MINIMAL_CAP),
        }
    }

    fn audio_bps(q: Quality) -> u32 {
        if q == Quality::Minimal { 96_000 } else { 128_000 }
    }

    pub fn estimate(&self, s: &Settings) -> u64 {
        let secs = (s.to.min(self.duration) - s.from).max(0.0);
        let audio = if s.tracks.iter().any(|&t| t) {
            Self::audio_bps(s.quality) as f32
        } else {
            0.0
        };
        ((self.target_bps(s) + audio) * secs / 8.0) as u64
    }

    pub fn export_args(&self, s: &Settings, out: &Path) -> Vec<String> {
        let mut a: Vec<String> = ["-nostdin", "-v", "error", "-y"].map(String::from).to_vec();
        let trimmed = self.trimmed(s.from, s.to);
        if trimmed {
            a.extend(["-ss".into(), secs(s.from), "-t".into(), secs(s.to - s.from)]);
        }
        a.extend(["-i".into(), self.path.to_string_lossy().into_owned()]);
        a.extend(["-map", "0:v:0"].map(String::from));
        if self.copies(s) {
            a.extend(["-c:v", "copy"].map(String::from));
        } else {
            let mut vf = Vec::new();
            if self.reduces_fps(s.fps) {
                vf.push(format!("fps={}", s.fps));
            }
            if s.quality == Quality::Minimal {
                vf.push(format!("scale=w='min(iw,{MINIMAL_WIDTH})':h=-2"));
            }
            if !vf.is_empty() {
                a.extend(["-vf".into(), vf.join(",")]);
            }
            a.extend(["-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p"].map(String::from));
            if s.quality == Quality::Original {
                a.extend(["-crf", "18"].map(String::from));
            } else {
                let bps = self.target_bps(s).max(40_000.0);
                a.extend([
                    "-b:v".to_string(),
                    format!("{}", bps as u32),
                    "-maxrate".into(),
                    format!("{}", (bps * 1.5) as u32),
                    "-bufsize".into(),
                    format!("{}", (bps * 2.0) as u32),
                ]);
            }
        }
        match audio_graph(&s.tracks) {
            None => a.push("-an".into()),
            Some(graph) => {
                a.extend(["-filter_complex".into(), graph, "-map".into(), "[a]".into()]);
                a.extend([
                    "-c:a".into(),
                    "aac".into(),
                    "-b:a".into(),
                    format!("{}", Self::audio_bps(s.quality)),
                ]);
            }
        }
        a.extend(["-movflags", "+faststart", "-progress", "pipe:1", "-nostats"].map(String::from));
        a.push(out.to_string_lossy().into_owned());
        a
    }
}

fn audio_graph(tracks: &[bool]) -> Option<String> {
    let chain = |i: usize| if i == MIC { DENOISE } else { "anull" };
    let on: Vec<usize> = (0..tracks.len()).filter(|&i| tracks[i]).collect();
    match on.as_slice() {
        [] => None,
        [i] => Some(format!("[0:a:{i}]{}[a]", chain(*i))),
        many => {
            let inputs: String = many.iter().map(|&i| format!("[0:a:{i}]{}[t{i}];", chain(i))).collect();
            let labels: String = many.iter().map(|i| format!("[t{i}]")).collect();
            Some(format!("{inputs}{labels}amix=inputs={}:normalize=0[a]", many.len()))
        }
    }
}

fn secs(t: f32) -> String {
    format!("{:.3}", t.max(0.0))
}

static GEN: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> u64 {
    GEN.fetch_add(1, Ordering::Relaxed)
}

fn ffmpeg(args: &[String], nice: bool) -> std::io::Result<Child> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    unsafe {
        cmd.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            if nice {
                libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            }
            Ok(())
        });
    }
    cmd.spawn()
}

fn drain(stderr: Option<std::process::ChildStderr>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = stderr {
            let _ = e.read_to_string(&mut s);
        }
        s.lines().last().unwrap_or_default().to_string()
    })
}

pub struct Proc {
    pid: i32,
}

impl Proc {
    pub fn kill(&self) {
        unsafe {
            libc::kill(self.pid, libc::SIGKILL);
        }
    }
}

const MAX_PENDING: usize = 3;

#[derive(Default)]
pub struct Frames {
    free: Mutex<Vec<Vec<u8>>>,
    pending: AtomicUsize,
}

impl Frames {
    pub fn recycle(&self, buf: Vec<u8>) {
        let _ = self
            .pending
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_sub(1)));
        if let Ok(mut free) = self.free.lock()
            && free.len() < MAX_PENDING
        {
            free.push(buf);
        }
    }
}

pub type FramePool = Arc<Frames>;

pub struct PlayRequest<'a> {
    pub path: &'a Path,
    pub from: f32,
    pub to: f32,
    pub size: (u32, u32),
    pub tracks: &'a [bool],
    pub still: bool,
}

pub fn play(req: PlayRequest, id: u64, pool: FramePool, tx: Sender<Msg>) -> Result<Proc, String> {
    let (w, h) = req.size;
    let mut a: Vec<String> = ["-nostdin", "-v", "error"].map(String::from).to_vec();
    a.extend([
        "-ss".into(),
        secs(req.from),
        "-t".into(),
        secs(req.to - req.from),
        "-i".into(),
        req.path.to_string_lossy().into_owned(),
    ]);
    let audio = if req.still { None } else { audio_graph(req.tracks) };
    let pace = if req.still {
        String::new()
    } else {
        format!("fps={PREVIEW_FPS},")
    };
    let mut graph = format!(
        "[0:v:0]{pace}scale={w}:{h}:force_original_aspect_ratio=decrease:flags=bilinear,\
         pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=0x0b0c0f,format=bgra[v]"
    );
    if let Some(g) = &audio {
        graph.push(';');
        graph.push_str(g);
    }
    a.extend(["-filter_complex".into(), graph, "-map".into(), "[v]".into()]);
    if req.still {
        a.extend(["-frames:v", "1"].map(String::from));
    }
    a.extend(["-f", "rawvideo", "pipe:1"].map(String::from));
    if audio.is_some() {
        a.extend(
            [
                "-map",
                "[a]",
                "-f",
                "pulse",
                "-buffer_duration",
                "40",
                "-name",
                "Ahri",
                "Prévia",
            ]
            .map(String::from),
        );
    }

    let mut child = ffmpeg(&a, false).map_err(|e| format!("ffmpeg: {e}"))?;
    let pid = child.id() as i32;
    let mut stdout = child.stdout.take().ok_or("ffmpeg stdout")?;
    let errors = drain(child.stderr.take());
    let still = req.still;
    let len = w as usize * h as usize * 4;
    std::thread::spawn(move || {
        let mut start = None;
        for index in 0u32.. {
            let mut buf = pool.free.lock().ok().and_then(|mut p| p.pop()).unwrap_or_default();
            buf.resize(len, 0);
            if stdout.read_exact(&mut buf).is_err() {
                break;
            }
            if !still {
                let due = *start.get_or_insert_with(Instant::now) + Duration::from_secs_f32(index as f32 / PREVIEW_FPS);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
            if pool.pending.fetch_add(1, Ordering::Relaxed) >= MAX_PENDING {
                pool.recycle(buf);
                continue;
            }
            if tx.send(Msg::Media(Event::Frame { id, index, data: buf })).is_err() {
                return;
            }
        }
        let err = errors.join().unwrap_or_default();
        let failed = child.wait().is_ok_and(|s| !s.success() && s.code().is_some());
        if failed && !err.is_empty() {
            eprintln!("ahri: preview: {err}");
        }
        let _ = tx.send(Msg::Media(Event::Ended { id, failed }));
    });
    Ok(Proc { pid })
}

pub fn load_waves(path: &Path, review: u64, tx: Sender<Msg>) {
    for track in 0..TRACKS {
        let path = path.to_path_buf();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let peaks = wave(&path, track)
                .map_err(|e| eprintln!("ahri: wave {track}: {e}"))
                .ok();
            let _ = tx.send(Msg::Media(Event::Wave { review, track, peaks }));
        });
    }
}

pub fn probe(path: &Path, review: u64, tx: Sender<Msg>) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=duration,avg_frame_rate,width,height",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(&path)
            .stdin(Stdio::null())
            .output();
        let text = out
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .unwrap_or_default();
        let (secs, fps, size) = parse_probe(&text);
        if secs.is_none() {
            eprintln!("ahri: probe {}: no video duration", path.display());
        }
        let _ = tx.send(Msg::Media(Event::Probed {
            review,
            secs,
            fps,
            size,
        }));
    });
}

fn parse_probe(text: &str) -> (Option<f32>, Option<f32>, Option<(u32, u32)>) {
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))
            .map(str::to_string)
    };
    let secs = field("duration")
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|&v| v > 0.0);
    let fps = field("avg_frame_rate")
        .and_then(|v| {
            let (n, d) = v.split_once('/').unwrap_or((&v, "1"));
            Some(n.parse::<f32>().ok()? / d.parse::<f32>().ok()?)
        })
        .filter(|v| v.is_finite() && *v > 0.0);
    let dim = |key: &str| field(key).and_then(|v| v.parse::<u32>().ok()).filter(|&v| v > 0);
    (secs, fps, dim("width").zip(dim("height")))
}

fn wave(path: &Path, track: usize) -> Result<Vec<f32>, String> {
    let args: Vec<String> = [
        "-nostdin",
        "-v",
        "error",
        "-i",
        &path.to_string_lossy(),
        "-map",
        &format!("0:a:{track}"),
        "-ac",
        "1",
        "-ar",
        &WAVE_RATE.to_string(),
        "-f",
        "s16le",
        "pipe:1",
    ]
    .map(String::from)
    .to_vec();
    let mut child = ffmpeg(&args, true).map_err(|e| e.to_string())?;
    let errors = drain(child.stderr.take());
    let mut raw = Vec::new();
    child
        .stdout
        .take()
        .ok_or("stdout")?
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    let err = errors.join().unwrap_or_default();
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() || raw.is_empty() {
        return Err(err);
    }
    Ok(peaks(raw.as_chunks::<2>().0, WAVE_BUCKETS))
}

fn peaks(samples: &[[u8; 2]], buckets: usize) -> Vec<f32> {
    (0..buckets)
        .map(|b| {
            let start = b * samples.len() / buckets;
            let end = ((b + 1) * samples.len() / buckets).max(start + 1).min(samples.len());
            let peak = samples[start..end]
                .iter()
                .map(|s| i16::from_le_bytes(*s).unsigned_abs())
                .max()
                .unwrap_or(0);
            peak as f32 / 32768.0
        })
        .collect()
}

pub fn export(source: &Source, s: &Settings, out: &Path, id: u64, tx: Sender<Msg>) -> Result<Proc, String> {
    let args = source.export_args(s, out);
    let mut child = ffmpeg(&args, true).map_err(|e| format!("ffmpeg: {e}"))?;
    let pid = child.id() as i32;
    let stdout = child.stdout.take().ok_or("ffmpeg stdout")?;
    let errors = drain(child.stderr.take());
    let total = ((s.to - s.from).max(0.01) * 1_000_000.0) as f64;
    let out = out.to_path_buf();
    std::thread::spawn(move || {
        let mut last = 0.0f32;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok()) {
                let done = (us / total).clamp(0.0, 1.0) as f32;
                if done - last >= 0.02 {
                    last = done;
                    let _ = tx.send(Msg::Media(Event::Progress { id, done }));
                }
            }
        }
        let err = errors.join().unwrap_or_default();
        let status = child.wait();
        let result = match status {
            Ok(st) if st.success() => out.metadata().map(|m| m.len()).map_err(|e| e.to_string()),
            Ok(st) if err.contains("No space left") => Err(format!(
                "O ffmpeg parou ({st}): o disco está cheio; libere espaço e tente de novo"
            )),
            Ok(st) => Err(format!("O ffmpeg parou ({st}). Mensagem do ffmpeg: {err}")),
            Err(e) => Err(e.to_string()),
        };
        let _ = tx.send(Msg::Media(Event::Exported { id, result }));
    });
    Ok(Proc { pid })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> Source {
        Source {
            path: PathBuf::from("/v/.ahri-raw-x.mp4"),
            duration: 10.0,
            bytes: 2_500_000,
            fps: 60.0,
            width: 1920,
            calibration: 1.0,
        }
    }

    fn settings(quality: Quality, from: f32, to: f32, tracks: [bool; 2]) -> Settings {
        at_fps(quality, RECORD_FPS, from, to, tracks)
    }

    fn at_fps(quality: Quality, fps: u32, from: f32, to: f32, tracks: [bool; 2]) -> Settings {
        Settings {
            tracks: tracks.to_vec(),
            quality,
            fps,
            from,
            to,
        }
    }

    fn args(s: &Settings) -> String {
        source().export_args(s, Path::new("/v/out.mp4")).join(" ")
    }

    #[test]
    fn untrimmed_original_copies_video() {
        let a = args(&settings(Quality::Original, 0.0, 10.0, [true, false]));
        assert!(a.contains("-c:v copy"));
        assert!(!a.contains("-ss "));
        assert!(a.contains("[0:a:0]anull[a]"));
    }

    #[test]
    fn trimmed_export_seeks_and_reencodes() {
        let a = args(&settings(Quality::Original, 1.5, 6.0, [true, true]));
        assert!(a.contains("-ss 1.500 -t 4.500 -i /v/.ahri-raw-x.mp4"));
        assert!(a.contains("-c:v libx264"));
        assert!(a.contains(&format!(
            "[0:a:0]anull[t0];[0:a:1]{DENOISE}[t1];[t0][t1]amix=inputs=2:normalize=0[a]"
        )));
    }

    #[test]
    fn no_tracks_drops_audio() {
        let a = args(&at_fps(Quality::Minimal, 30, 0.0, 10.0, [false, false]));
        assert!(a.contains("-an"));
        assert!(!a.contains("-filter_complex"));
        assert!(a.contains("-vf fps=30,scale="));
    }

    #[test]
    fn lower_fps_reencodes_original() {
        let a = args(&at_fps(Quality::Original, 30, 0.0, 10.0, [true, false]));
        assert!(a.contains("-vf fps=30 -c:v libx264"));
        assert!(a.contains("-crf 18"));
        assert!(!a.contains("-c:v copy"));
    }

    #[test]
    fn record_fps_keeps_frames() {
        let a = args(&at_fps(Quality::Light, RECORD_FPS, 0.0, 10.0, [true, false]));
        assert!(!a.contains("fps="));
        assert!(!a.contains("-vf"));
    }

    #[test]
    fn lower_fps_is_smaller() {
        let src = source();
        let size = |fps| src.estimate(&at_fps(Quality::Original, fps, 0.0, 10.0, [true, false]));
        assert!(size(30) < size(60));
        assert_eq!(size(60), size(120));
    }

    #[test]
    fn probe_reads_duration_and_rate() {
        let (secs, fps, size) = parse_probe("width=1600\nheight=1000\navg_frame_rate=7200/121\nduration=12.100000\n");
        assert_eq!(secs, Some(12.1));
        assert!((fps.unwrap() - 59.504).abs() < 0.01);
        assert_eq!(size, Some((1600, 1000)));
        assert_eq!(parse_probe("avg_frame_rate=0/0\nduration=N/A\n"), (None, None, None));
    }

    #[test]
    fn lower_quality_is_smaller() {
        let src = source();
        let size = |q| src.estimate(&settings(q, 0.0, 10.0, [true, false]));
        assert!(size(Quality::Original) > size(Quality::Light));
        assert!(size(Quality::Light) > size(Quality::Minimal));
        let half = src.estimate(&settings(Quality::Light, 0.0, 5.0, [true, false]));
        assert_eq!(half, size(Quality::Light) / 2);
    }

    #[test]
    fn peaks_keep_loudest_sample_per_bucket() {
        let samples = [0i16, 100, -32768, 5, 16384, 0].map(i16::to_le_bytes);
        assert_eq!(peaks(&samples, 3), vec![100.0 / 32768.0, 1.0, 0.5]);
    }

    #[test]
    fn reencoded_original_follows_the_frame_rate() {
        let mut src = source();
        src.fps = 120.0;
        let size = |fps| src.estimate(&at_fps(Quality::Original, fps, 0.0, 10.0, [false, false]));
        let copy = size(120);
        assert!(size(30) < copy / 2);
        assert!(size(60) < copy);
        assert!(size(30) < size(60));
    }

    #[test]
    fn copy_needs_the_source_frame_rate() {
        let mut src = source();
        src.fps = 59.5;
        let a = src.export_args(
            &at_fps(Quality::Original, 60, 0.0, 10.0, [false, false]),
            Path::new("/v/o.mp4"),
        );
        assert!(a.join(" ").contains("-c:v copy"));
        src.fps = 120.0;
        let a = src.export_args(
            &at_fps(Quality::Original, 60, 0.0, 10.0, [false, false]),
            Path::new("/v/o.mp4"),
        );
        assert!(a.join(" ").contains("-vf fps=60"));
    }

    #[test]
    fn calibration_matches_an_exact_original_export() {
        let mut src = source();
        let s = at_fps(Quality::Original, 30, 0.0, 10.0, [false, false]);
        let estimate = src.estimate(&s);
        src.calibrate(&s, estimate / 2);
        let after = src.estimate(&s) as f64;
        assert!((after / (estimate / 2) as f64 - 1.0).abs() < 0.01);
        let light = at_fps(Quality::Light, 30, 0.0, 10.0, [false, false]);
        src.calibrate(&light, 1);
        assert!((src.estimate(&s) as f64 / after - 1.0).abs() < 0.01);
    }
}
