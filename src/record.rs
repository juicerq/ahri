use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant};

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::Msg;

pub struct Recording {
    pid: Arc<AtomicI32>,
    stopped: Arc<AtomicBool>,
    pub path: PathBuf,
    pub size: (u32, u32),
    pub started: Instant,
}

impl Recording {
    pub fn start(x: i32, y: i32, w: u32, h: u32, audio: Vec<&'static str>, tx: Sender<Msg>) -> Result<Self, String> {
        let dir = dir();
        let denied = |e: std::io::Error| format!("Não foi possível gravar em {}: {}", dir.display(), explain(&e));
        std::fs::create_dir_all(&dir).map_err(denied)?;
        let name = unused(&dir, &chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string());
        let path = dir.join(format!("{RAW_PREFIX}{name}.mp4"));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(denied)?;
        let region = format!("{w}x{h}+{x}+{y}");

        let child = spawn(&region, &audio, &path).map_err(|e| {
            let _ = std::fs::remove_file(&path);
            spawn_error(&e)
        })?;
        let pid = Arc::new(AtomicI32::new(child.id() as i32));
        let stopped = Arc::new(AtomicBool::new(false));
        let (out, thread_pid, thread_stopped) = (path.clone(), pid.clone(), stopped.clone());
        std::thread::spawn(move || {
            let (mut child, mut audio) = (child, audio);
            let notice = Arc::new(AtomicI32::new(0));
            loop {
                let (last, audio_failed) = recorder_failure(&mut child);
                let status = child.wait();
                thread_pid.store(0, Ordering::SeqCst);
                let written = out.metadata().is_ok_and(|m| m.len() > 0);
                let clean = status.as_ref().is_ok_and(|s| s.success());
                let mut reason = describe(&status, &last);
                if !written && audio_failed && !audio.is_empty() && !thread_stopped.load(Ordering::SeqCst) {
                    let dropped = audio.pop().unwrap_or_default();
                    eprintln!("ahri: recorder failed with {dropped} ({reason}), retrying without it");
                    let body = if audio.is_empty() {
                        "O áudio não pôde ser gravado. A gravação continua sem som."
                    } else {
                        "O microfone não pôde ser gravado. A gravação continua só com o som do sistema."
                    };
                    let id = notice.fetch_add(1, Ordering::SeqCst) + 1;
                    let (notice, tx) = (notice.clone(), tx.clone());
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(1500));
                        if notice.load(Ordering::SeqCst) == id {
                            let _ = tx.send(Msg::Notify("Gravando com menos áudio".into(), body.into()));
                        }
                    });
                    match spawn(&region, &audio, &out) {
                        Ok(next) => {
                            thread_pid.store(next.id() as i32, Ordering::SeqCst);
                            child = next;
                            if thread_stopped.load(Ordering::SeqCst) {
                                interrupt(&thread_pid);
                            }
                            continue;
                        }
                        Err(e) => reason = spawn_error(&e),
                    }
                }
                notice.fetch_add(1, Ordering::SeqCst);
                let result = if written && (clean || playable(&out)) {
                    if !clean {
                        eprintln!("ahri: recorder ended badly ({reason}) but the video plays, keeping it");
                    }
                    Ok(out)
                } else if written && !worthless(&out) {
                    let reason = sentence(&reason);
                    match publish_tagged(&out, &out, INCOMPLETE) {
                        Ok(kept) => Err(format!("{reason} O arquivo incompleto ficou em {}.", kept.display())),
                        Err(e) => Err(format!(
                            "{reason} O arquivo incompleto ficou em {}: {}.",
                            out.display(),
                            explain(&e)
                        )),
                    }
                } else if thread_stopped.load(Ordering::SeqCst) && !written && (clean || interrupted(&status)) {
                    eprintln!("ahri: stopped before anything was written ({reason})");
                    let _ = std::fs::remove_file(&out);
                    Err("A gravação foi parada antes de o gravador começar.".into())
                } else {
                    let _ = std::fs::remove_file(&out);
                    Err(format!(
                        "{} Tente de novo. Se repetir, o erro completo está em journalctl --user -u ahri.",
                        sentence(&reason)
                    ))
                };
                let _ = tx.send(Msg::RecordingDone(result));
                return;
            }
        });

        Ok(Self {
            pid,
            stopped,
            path,
            size: (w, h),
            started: Instant::now(),
        })
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        interrupt(&self.pid);
    }

    pub fn force(&self, signal: i32) {
        signal_pid(&self.pid, signal);
    }
}

fn recorder(home: Option<PathBuf>) -> Command {
    let path = home
        .map(|home| home.join(".local/lib/ahri/gpu-screen-recorder"))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("gpu-screen-recorder"));
    Command::new(path)
}

fn spawn(region: &str, audio: &[&str], path: &Path) -> std::io::Result<Child> {
    use std::os::unix::process::CommandExt;
    let mut cmd = recorder(std::env::home_dir());
    unsafe {
        cmd.pre_exec(|| {
            for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGQUIT, libc::SIGHUP, libc::SIGPIPE] {
                libc::signal(sig, libc::SIG_DFL);
            }
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGINT);
            Ok(())
        });
    }
    cmd.args(["-w", region])
        .args(["-f", &crate::media::RECORD_FPS.to_string()])
        .args(["-k", "h264", "-c", "mp4", "-cursor", "yes"])
        .args(audio.iter().flat_map(|a| ["-a", a]))
        .args(["-fallback-cpu-encoding", "yes", "-o"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
}

fn spawn_error(e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        "O gpu-screen-recorder não está instalado".into()
    } else {
        format!("Não foi possível iniciar o gpu-screen-recorder: {e}")
    }
}

fn describe(status: &std::io::Result<std::process::ExitStatus>, last: &str) -> String {
    use std::os::unix::process::ExitStatusExt;
    let what = match status {
        Ok(s) if s.success() => "O gravador terminou sem gravar nada".to_string(),
        Ok(s) => match (s.code(), s.signal()) {
            (Some(code), _) => format!("O gravador parou com o código {code}"),
            (_, Some(sig)) => format!("O gravador foi encerrado pelo sinal {sig}"),
            _ => "O gravador parou".to_string(),
        },
        Err(e) => format!("Não foi possível acompanhar o gravador: {e}"),
    };
    let detail = last.trim().trim_start_matches("gsr error:").trim();
    let detail = match detail.char_indices().nth(160) {
        Some((cut, _)) => format!("{}…", &detail[..cut]),
        None => detail.to_string(),
    };
    if detail.is_empty() {
        what
    } else {
        format!("{what}. Mensagem do gravador: {detail}")
    }
}

fn interrupted(status: &std::io::Result<std::process::ExitStatus>) -> bool {
    use std::os::unix::process::ExitStatusExt;
    status
        .as_ref()
        .is_ok_and(|s| s.signal() == Some(libc::SIGINT) || s.code() == Some(130))
}

pub fn sentence(text: &str) -> String {
    let text = text.trim_end();
    if text.ends_with(['.', '…', '!', '?']) {
        text.to_string()
    } else {
        format!("{text}.")
    }
}

fn worthless(path: &Path) -> bool {
    let len = path.metadata().map_or(0, |m| m.len());
    len == 0 || (len < MIN_KEEP && !playable(path))
}

pub fn explain(e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::PermissionDenied => "sem permissão de escrita; libere a escrita na pasta e tente de novo".into(),
        ErrorKind::StorageFull => "o disco está cheio; libere espaço e tente de novo".into(),
        ErrorKind::QuotaExceeded => "a cota de disco acabou; libere espaço e tente de novo".into(),
        ErrorKind::ReadOnlyFilesystem => "o disco está protegido contra escrita".into(),
        ErrorKind::NotFound => "a pasta não existe".into(),
        _ => e.to_string(),
    }
}

fn playable(path: &Path) -> bool {
    Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name",
        ])
        .args(["-of", "csv=p=0"])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.trim_ascii().is_empty())
}

fn recorder_failure(child: &mut Child) -> (String, bool) {
    use std::io::BufRead;
    let Some(stderr) = child.stderr.take() else {
        return (String::new(), false);
    };
    let (mut last, mut audio) = (String::new(), false);
    for line in std::io::BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line).into_owned();
        let lower = line.to_lowercase();
        let failure = [
            "error",
            "fail",
            "invalid",
            "not a valid",
            "could not",
            "cannot",
            "unable",
        ]
        .iter()
        .any(|w| lower.contains(w));
        if !failure {
            continue;
        }
        eprintln!("ahri: gpu-screen-recorder: {line}");
        audio |= ["audio", "pulse", "pa_", "sound"].iter().any(|w| lower.contains(w));
        last = line;
    }
    (last, audio)
}

fn interrupt(pid: &AtomicI32) {
    signal_pid(pid, libc::SIGINT);
}

fn signal_pid(pid: &AtomicI32, signal: i32) {
    let pid = pid.load(Ordering::SeqCst);
    if pid > 0 {
        unsafe {
            libc::kill(pid, signal);
        }
    }
}

const RAW_PREFIX: &str = ".ahri-raw-";
const MIN_KEEP: u64 = 64 * 1024;
const PROBE_PREFIX: &str = ".ahri-probe-";
pub const INCOMPLETE: &str = "-incompleto";
const EXPORT_PREFIX: &str = ".ahri-export-";

pub fn dir() -> PathBuf {
    user_dir("XDG_VIDEOS_DIR", "Videos").join("Ahri")
}

pub fn pictures() -> PathBuf {
    user_dir("XDG_PICTURES_DIR", "Pictures").join("Ahri")
}

fn stem(raw: &Path) -> String {
    let name = raw
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.trim_start_matches(RAW_PREFIX).trim_end_matches(".mp4").to_string()
}

fn numbered(stem: &str, n: u32) -> String {
    if n == 1 {
        format!("ahri_{stem}.mp4")
    } else {
        format!("ahri_{stem}-{n}.mp4")
    }
}

pub fn writable_dir() -> Result<PathBuf, String> {
    let dir = dir();
    let denied = |e: std::io::Error| format!("Não foi possível gravar em {}: {}", dir.display(), explain(&e));
    std::fs::create_dir_all(&dir).map_err(denied)?;
    let probe = dir.join(format!("{PROBE_PREFIX}{}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)
        .map_err(denied)?;
    let _ = std::fs::remove_file(&probe);
    Ok(dir)
}

pub fn publish(src: &Path, raw: &Path) -> std::io::Result<PathBuf> {
    publish_tagged(src, raw, "")
}

fn publish_tagged(src: &Path, raw: &Path, tag: &str) -> std::io::Result<PathBuf> {
    let stem = format!("{}{tag}", stem(raw));
    for n in 1.. {
        let dst = raw.with_file_name(numbered(&stem, n));
        match move_new(src, &dst) {
            Ok(()) => return Ok(dst),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn move_new(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other);
    let (from, to) = (c(src)?, c(dst)?);
    let moved = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if moved == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() != Some(libc::EINVAL) {
        return Err(err);
    }
    std::fs::hard_link(src, dst)?;
    if let Err(e) = std::fs::remove_file(src) {
        eprintln!("ahri: remove {} after linking: {e}", src.display());
    }
    Ok(())
}

pub fn trash(path: &Path) -> Result<(), String> {
    let out = Command::new("gio")
        .arg("trash")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(|e| format!("gio: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn save_png(png: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let dir = pictures();
    std::fs::create_dir_all(&dir)?;
    let stem = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
    for n in 1.. {
        let name = if n == 1 {
            format!("ahri_{stem}.png")
        } else {
            format!("ahri_{stem}-{n}.png")
        };
        let path = dir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => return file.write_all(png).map(|()| path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

pub fn encode_path(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::new();
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn export_path(raw: &Path, id: u64) -> PathBuf {
    raw.with_file_name(format!("{EXPORT_PREFIX}{id}.mp4"))
}

pub fn audio_sources() -> Vec<&'static str> {
    let listed = recorder(std::env::home_dir())
        .arg("--list-audio-devices")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let has = |name: &str| listed.lines().any(|l| l.split('|').next() == Some(name));
    match (has("default_output"), has("default_input")) {
        (true, true) => vec!["default_output", "default_input"],
        (true, false) => vec!["default_output"],
        _ => Vec::new(),
    }
}

pub fn recover() -> Vec<PathBuf> {
    let mut recovered = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return recovered;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let stray = name.starts_with(EXPORT_PREFIX) || name.starts_with(PROBE_PREFIX);
        if stray || (name.starts_with(RAW_PREFIX) && worthless(&path)) {
            let _ = std::fs::remove_file(&path);
        } else if name.starts_with(RAW_PREFIX) {
            let tag = if playable(&path) { "" } else { INCOMPLETE };
            match publish_tagged(&path, &path, tag) {
                Ok(to) => {
                    eprintln!("ahri: recovered {}", to.display());
                    recovered.push(to);
                }
                Err(e) => eprintln!("ahri: recover {}: {e}", path.display()),
            }
        }
    }
    recovered
}

fn unused(dir: &Path, stem: &str) -> String {
    (1..)
        .map(|n| {
            if n == 1 {
                stem.to_string()
            } else {
                format!("{stem}-{n}")
            }
        })
        .find(|s| !dir.join(format!("{RAW_PREFIX}{s}.mp4")).exists() && !dir.join(format!("ahri_{s}.mp4")).exists())
        .unwrap_or_default()
}

fn user_dir(key: &str, fallback: &str) -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let dirs = std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    resolve_user_dir(&dirs, key, &home).unwrap_or_else(|| home.join(fallback))
}

fn resolve_user_dir(dirs: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let value = dirs
        .lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))?
        .trim()
        .trim_matches('"');
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    let disabled = path.components().eq(home.components());
    (path.is_absolute() && !disabled).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_never_replaces_an_existing_video() {
        let dir = std::env::temp_dir().join(format!("ahri-publish-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join(".ahri-raw-t.mp4");
        let export = export_path(&raw, 7);
        assert_eq!(export, dir.join(".ahri-export-7.mp4"));
        std::fs::write(dir.join("ahri_t.mp4"), b"old").unwrap();
        std::fs::write(&export, b"new").unwrap();
        let out = publish(&export, &raw).unwrap();
        assert_eq!(out, dir.join("ahri_t-2.mp4"));
        assert_eq!(std::fs::read(dir.join("ahri_t.mp4")).unwrap(), b"old");
        assert_eq!(std::fs::read(&out).unwrap(), b"new");
        assert!(!export.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unused_skips_names_taken_by_raw_or_final_files() {
        let dir = std::env::temp_dir().join(format!("ahri-unused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unused(&dir, "t"), "t");
        std::fs::write(dir.join("ahri_t.mp4"), b"").unwrap();
        std::fs::write(dir.join(".ahri-raw-t-2.mp4"), b"").unwrap();
        assert_eq!(unused(&dir, "t"), "t-3");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ahri-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn private_recorder_is_optional() {
        let home = scratch("recorder");
        let program = || PathBuf::from(recorder(Some(home.clone())).get_program());
        assert_eq!(program(), Path::new("gpu-screen-recorder"));
        let private = home.join(".local/lib/ahri/gpu-screen-recorder");
        std::fs::create_dir_all(private.parent().unwrap()).unwrap();
        std::fs::copy("/usr/bin/true", &private).unwrap();
        assert_eq!(program(), private);
        std::fs::remove_dir_all(home.clone()).unwrap();
        assert_eq!(program(), Path::new("gpu-screen-recorder"));
    }

    #[test]
    fn user_dirs_follow_the_xdg_file() {
        let home = Path::new("/home/u");
        let dirs =
            "# comment\nXDG_VIDEOS_DIR=\"$HOME/Vídeos\"\nXDG_PICTURES_DIR=\"/data/fotos\"\nXDG_MUSIC_DIR=\"$HOME/\"\n";
        assert_eq!(
            resolve_user_dir(dirs, "XDG_VIDEOS_DIR", home),
            Some(home.join("Vídeos"))
        );
        assert_eq!(
            resolve_user_dir(dirs, "XDG_PICTURES_DIR", home),
            Some(PathBuf::from("/data/fotos"))
        );
        assert_eq!(resolve_user_dir(dirs, "XDG_MUSIC_DIR", home), None);
        assert_eq!(resolve_user_dir(dirs, "XDG_DOWNLOAD_DIR", home), None);
        assert_eq!(
            resolve_user_dir("XDG_VIDEOS_DIR=\"relative\"", "XDG_VIDEOS_DIR", home),
            None
        );
    }

    #[test]
    fn messages_end_as_sentences() {
        assert_eq!(sentence("O gravador parou"), "O gravador parou.");
        assert_eq!(sentence("capture failed…"), "capture failed…");
        assert_eq!(sentence("Pronto. "), "Pronto.");
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(explain(&denied).starts_with("sem permissão de escrita; libere"));
    }

    #[test]
    fn failure_detail_is_capped() {
        let status = Command::new("false").status();
        let text = describe(&status, &format!("gsr error: {}", "x".repeat(400)));
        assert!(text.starts_with("O gravador parou com o código 1. Mensagem do gravador: xxx"));
        assert!(text.ends_with('…'));
        assert!(text.chars().count() < 220);
    }

    #[test]
    fn incomplete_recordings_get_their_own_name() {
        let dir = scratch("tagged");
        let raw = dir.join(".ahri-raw-t.mp4");
        std::fs::write(dir.join("ahri_t.mp4"), b"good").unwrap();
        std::fs::write(&raw, b"broken").unwrap();
        let out = publish_tagged(&raw, &raw, INCOMPLETE).unwrap();
        assert_eq!(out, dir.join("ahri_t-incompleto.mp4"));
        assert_eq!(std::fs::read(dir.join("ahri_t.mp4")).unwrap(), b"good");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn move_new_never_replaces() {
        let dir = scratch("move");
        let (src, dst) = (dir.join("a"), dir.join("b"));
        std::fs::write(&src, b"data").unwrap();
        std::fs::write(&dst, b"keep").unwrap();
        assert!(move_new(&src, &dst).is_err());
        assert_eq!(std::fs::read(&dst).unwrap(), b"keep");
        assert!(src.exists());
        std::fs::remove_file(&dst).unwrap();
        move_new(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"data");
        assert!(!src.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn empty_raws_are_worthless_and_big_ones_are_kept() {
        let dir = scratch("worth");
        let (empty, big) = (dir.join("e.mp4"), dir.join("b.mp4"));
        std::fs::write(&empty, b"").unwrap();
        std::fs::write(&big, vec![0u8; MIN_KEEP as usize]).unwrap();
        assert!(worthless(&empty));
        assert!(!worthless(&big));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
