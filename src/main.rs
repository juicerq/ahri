mod capture;
mod clipboard;
mod draw;
mod media;
mod overlay;
mod record;
mod review;
mod shortcuts;
mod text;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{EventLoop, LoopHandle, channel},
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, Proxy, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_keyboard, wl_output, wl_pointer, wl_region, wl_seat, wl_shm, wl_surface},
        },
        protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler, cursor_shape::CursorShapeManager},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
        },
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};

use clipboard::{Clipboard, Payload};
use draw::{Sel, Tool};
use overlay::{Mode, Outcome, Overlay};
use record::Recording;
use review::{Panel, Review};
use shortcuts::Action;

pub enum Msg {
    Shortcut(Action),
    RecordingDone(Result<PathBuf, String>),
    Media(media::Event),
    Notify(String, String),
    Confirm(String, String),
    Fatal(String),
}

const BTN_LEFT: u32 = 0x110;
const NAMESPACE: &str = "utility";
const POOL: usize = 1920 * 1080 * 4 * 2;
const STOP_GRACE: Duration = Duration::from_secs(10);

pub struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    wayland: Connection,
    viewporter: WpViewporter,
    cursor_shape: Option<CursorShapeManager>,
    pool: SlotPool,
    pub clipboard: Option<Clipboard>,
    dbus: zbus::Connection,
    tx: channel::Sender<Msg>,
    qh: QueueHandle<App>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    cursor_device: Option<WpCursorShapeDeviceV1>,
    modifiers: Modifiers,
    pointer_serial: u32,
    cursor: Option<Shape>,
    overlay: Option<Overlay>,
    shields: Vec<Shield>,
    opened_at: Option<(Instant, Duration)>,
    pending_record: Option<(i32, i32, u32, u32)>,
    recording: Option<Recording>,
    record_output: Option<wl_output::WlOutput>,
    audio_probe: Option<std::thread::JoinHandle<Vec<&'static str>>>,
    audio_devices: Vec<&'static str>,
    loop_handle: LoopHandle<'static, App>,
    stopping: bool,
    review: Option<Panel>,
    review_opened: Option<Instant>,
    fatal: Option<String>,
}

pub struct Ud;

struct Shield {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    viewport: WpViewport,
    alpha: u8,
    buffer: Option<Buffer>,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("ahri: {e}");
        std::process::exit(1);
    }
}

fn lock() -> Result<std::fs::File, String> {
    use std::os::fd::AsRawFd;
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = dir.join("ahri.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err("another ahri is already running".into());
    }
    Ok(file)
}

fn run() -> Result<(), String> {
    let _lock = lock()?;
    let conn = Connection::connect_to_env().map_err(|e| format!("wayland: {e}"))?;
    let (globals, queue) = registry_queue_init::<App>(&conn).map_err(|e| format!("registry: {e}"))?;
    let qh = queue.handle();

    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new().map_err(|e| e.to_string())?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| e.to_string())?;

    let (tx, rx) = channel::channel::<Msg>();
    event_loop
        .handle()
        .insert_source(rx, |ev, _, app: &mut App| {
            if let channel::Event::Msg(msg) = ev {
                app.handle(msg);
            }
        })
        .map_err(|e| e.to_string())?;

    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let pool = SlotPool::new(POOL, &shm).map_err(|e| format!("shm pool: {e}"))?;

    let mut app = App {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?,
        layer_shell: LayerShell::bind(&globals, &qh).map_err(|e| format!("layer shell: {e}"))?,
        viewporter: globals
            .bind(&qh, 1..=1, Ud)
            .map_err(|e| format!("wp_viewporter: {e}"))?,
        cursor_shape: CursorShapeManager::bind(&globals, &qh).ok(),
        clipboard: Clipboard::bind(&globals, &qh).map_err(|e| eprintln!("ahri: {e}")).ok(),
        shm,
        wayland: conn.clone(),
        pool,
        dbus: zbus::block_on(zbus::Connection::session()).map_err(|e| format!("dbus: {e}"))?,
        tx: tx.clone(),
        qh: qh.clone(),
        keyboard: None,
        pointer: None,
        cursor_device: None,
        modifiers: Modifiers::default(),
        pointer_serial: 0,
        cursor: None,
        overlay: None,
        shields: Vec::new(),
        opened_at: None,
        pending_record: None,
        recording: None,
        record_output: None,
        audio_probe: Some(std::thread::spawn(record::audio_sources)),
        audio_devices: Vec::new(),
        loop_handle: event_loop.handle(),
        stopping: false,
        review: None,
        review_opened: None,
        fatal: None,
    };

    text::warm();
    let recovered = record::recover();
    let damaged = recovered
        .iter()
        .any(|p| p.to_string_lossy().ends_with(&format!("{}.mp4", record::INCOMPLETE)));
    let note = if damaged {
        " Um nome terminado em -incompleto indica um vídeo danificado, que pode não abrir."
    } else {
        ""
    };
    match recovered.as_slice() {
        [] => {}
        [one] => app.notify("Gravação recuperada", &format!("Salva em {}.{note}", one.display())),
        many => app.notify(
            "Gravações recuperadas",
            &format!("{} gravações salvas em {}.{note}", many.len(), record::dir().display()),
        ),
    }
    shortcuts::spawn(tx);
    eprintln!("ahri: ready");

    loop {
        event_loop.dispatch(None, &mut app).map_err(|e| e.to_string())?;
        if let Some(e) = app.fatal.take() {
            return Err(e);
        }
    }
}

impl App {
    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Shortcut(Action::Screenshot) => {
                if self.overlay.as_ref().is_some_and(Overlay::is_shot) {
                    self.close_overlay();
                } else if self.review.is_some() {
                    self.confirm(
                        "O painel de revisão está aberto",
                        "Salve ou descarte a gravação antes de tirar um print.",
                    );
                } else if self.overlay.is_none() {
                    self.open_shot(None);
                }
            }
            Msg::Shortcut(Action::Record) => {
                if self.review.is_some() {
                    self.confirm(
                        "O painel de revisão está aberto",
                        "Salve ou descarte a gravação antes de gravar outra.",
                    );
                    return;
                }
                if let Some(rec) = &self.recording {
                    if self.stopping {
                        self.confirm("Salvando a gravação", "O painel abre assim que o vídeo for finalizado.");
                    } else {
                        self.stopping = true;
                        rec.stop();
                        self.escalate_stop();
                        if let Some(ov) = self.overlay.as_mut().filter(|o| !o.is_shot()) {
                            let outcome = ov.set_stopping();
                            self.apply(outcome);
                        }
                    }
                } else if self.overlay.as_ref().is_some_and(|o| !o.is_shot()) {
                    self.close_overlay();
                } else if self.overlay.is_none() {
                    self.open_record(None);
                }
            }
            Msg::RecordingDone(result) => {
                let rec = self.recording.take();
                self.stopping = false;
                if self.overlay.as_ref().is_some_and(|o| !o.is_shot()) {
                    self.close_overlay();
                }
                match result {
                    Ok(path) => {
                        let (size, duration) = rec
                            .map(|r| (r.size, r.started.elapsed().as_secs_f32()))
                            .unwrap_or(((0, 0), 0.0));
                        eprintln!("ahri: recorded {}", path.display());
                        self.open_review(path, size, duration);
                    }
                    Err(e) => {
                        eprintln!("ahri: recording failed: {e}");
                        self.notify("Falha na gravação", &e);
                    }
                }
            }
            Msg::Media(ev) => {
                if let Some(r) = self.review.as_mut() {
                    let outcome = r.review.media(ev);
                    self.apply_review(outcome);
                }
            }
            Msg::Notify(summary, body) => self.notify(&summary, &body),
            Msg::Confirm(summary, body) => self.confirm(&summary, &body),
            Msg::Fatal(e) => self.fatal = Some(e),
        }
    }

    fn escalate_stop(&mut self) {
        use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
        let Some(path) = self.recording.as_ref().map(|r| r.path.clone()) else {
            return;
        };
        let mut tries = 0;
        let timer = Timer::from_duration(STOP_GRACE);
        let inserted = self.loop_handle.insert_source(timer, move |_, _, app: &mut App| {
            let Some(rec) = app.recording.as_ref().filter(|r| app.stopping && r.path == path) else {
                return TimeoutAction::Drop;
            };
            tries += 1;
            if tries == 1 {
                eprintln!("ahri: recorder ignored SIGINT, sending SIGTERM");
                rec.force(libc::SIGTERM);
                TimeoutAction::ToDuration(Duration::from_secs(5))
            } else {
                eprintln!("ahri: recorder ignored SIGTERM, killing it");
                rec.force(libc::SIGKILL);
                TimeoutAction::Drop
            }
        });
        if let Err(e) = inserted {
            eprintln!("ahri: stop timer: {e}");
        }
    }

    fn open_shot(&mut self, target: Option<wl_output::WlOutput>) {
        let started = Instant::now();
        let name = target
            .as_ref()
            .and_then(|o| self.output_state.info(o))
            .and_then(|i| i.name);
        match capture::capture(&self.dbus, name.as_deref()) {
            Ok(capture::Shot { image, bare, screen }) => {
                let captured = started.elapsed();
                let output = screen.and_then(|name| {
                    self.output_state
                        .outputs()
                        .find(|o| self.output_state.info(o).and_then(|i| i.name).as_deref() == Some(name.as_str()))
                });
                let (layer, viewport) = self.new_layer(output.as_ref(), KeyboardInteractivity::Exclusive);
                self.opened_at = Some((started, captured));
                self.overlay = Some(Overlay::new(
                    layer,
                    viewport,
                    Mode::Shot {
                        shot: image,
                        bare: Some(bare),
                        pointer: None,
                        hidden: false,
                    },
                ));
            }
            Err(e) => {
                eprintln!("ahri: capture failed: {e}");
                self.notify("Não foi possível capturar a tela", &e);
            }
        }
    }

    fn open_record(&mut self, target: Option<wl_output::WlOutput>) {
        if let Err(e) = record::writable_dir() {
            eprintln!("ahri: {e}");
            self.notify("Falha na gravação", &e);
            return;
        }
        let started = Instant::now();
        let (layer, viewport) = self.new_layer(target.as_ref(), KeyboardInteractivity::Exclusive);
        self.opened_at = Some((started, Duration::ZERO));
        self.overlay = Some(Overlay::new(layer, viewport, Mode::Record));
        self.collect_audio_probe();
        if self.audio_probe.is_none() {
            self.audio_probe = Some(std::thread::spawn(record::audio_sources));
        }
    }

    fn collect_audio_probe(&mut self) {
        if let Some(probe) = self.audio_probe.take_if(|p| p.is_finished())
            && let Ok(devices) = probe.join()
        {
            self.audio_devices = devices;
        }
    }

    fn open_review(&mut self, raw: PathBuf, size: (u32, u32), duration: f32) {
        let started = Instant::now();
        let output = self.record_output.take().or_else(|| self.output_state.outputs().next());
        let scale = output
            .as_ref()
            .and_then(|o| self.output_state.info(o))
            .map(|i| i.scale_factor.max(1) as f32)
            .unwrap_or(1.0);
        let qh = &self.qh;
        let surface = self.compositor.create_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, Ud);
        let layer =
            self.layer_shell
                .create_layer_surface(qh, surface, Layer::Overlay, Some(NAMESPACE), output.as_ref());
        layer.set_anchor(Anchor::empty());
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        match Review::new(scale, raw.clone(), size, duration, self.tx.clone()) {
            Ok(review) => {
                let r = Panel::new(layer, viewport, review);
                let (x, y, w, h) = r.review.input_rect();
                let region = self.compositor.wl_compositor().create_region(&self.qh, Ud);
                region.add(x, y, w, h);
                r.layer.wl_surface().set_input_region(Some(&region));
                region.destroy();
                r.layer.commit();
                self.review = Some(r);
                self.review_opened = Some(started);
            }
            Err(e) => {
                viewport.destroy();
                drop(layer);
                eprintln!("ahri: review: {e}");
                let body = match record::publish(&raw, &raw) {
                    Ok(to) => format!(
                        "O painel de revisão não abriu. A gravação foi salva em {}",
                        to.display()
                    ),
                    Err(err) => format!(
                        "O painel de revisão não abriu e a gravação ficou em {}: {err}",
                        raw.display()
                    ),
                };
                self.notify("Gravação salva sem revisão", &body);
            }
        }
    }

    fn close_review(&mut self) {
        if let Some(r) = self.review.take() {
            r.viewport.destroy();
            drop(r);
        }
        self.shrink_pool();
    }

    fn shrink_pool(&mut self) {
        if self.overlay.is_some() || self.review.is_some() || self.pool.len() <= POOL {
            return;
        }
        match SlotPool::new(POOL, &self.shm) {
            Ok(pool) => self.pool = pool,
            Err(e) => eprintln!("ahri: shm pool: {e}"),
        }
    }

    fn apply_review(&mut self, outcome: review::Outcome) {
        match outcome {
            review::Outcome::Nothing => {}
            review::Outcome::Redraw => {
                if let Some(r) = self.review.as_mut() {
                    r.dirty = true;
                }
                let qh = self.qh.clone();
                self.redraw_review(&qh);
            }
            review::Outcome::Close => self.close_review(),
            review::Outcome::Copied(path) => {
                self.close_review();
                let size = path.metadata().map(|m| m.len()).unwrap_or(0);
                eprintln!("ahri: saved {} ({} KiB)", path.display(), size / 1024);
                match self.copy_file(&path) {
                    Ok(()) => self.confirm("Vídeo salvo e copiado", &format!("Está em {}.", path.display())),
                    Err(e) => {
                        eprintln!("ahri: clipboard: {e}");
                        self.notify(
                            "Vídeo salvo, mas não copiado",
                            &format!("O vídeo está em {}", path.display()),
                        );
                    }
                }
            }
            review::Outcome::Failed(title, e) => {
                eprintln!("ahri: copy failed: {e}");
                self.notify(title, &e);
                let qh = self.qh.clone();
                self.redraw_review(&qh);
            }
        }
    }

    fn redraw_review(&mut self, qh: &QueueHandle<Self>) {
        let Some(r) = self.review.as_mut() else { return };
        if !r.configured {
            return;
        }
        if r.frame_pending {
            r.dirty = true;
            return;
        }
        let render_started = Instant::now();
        if let Err(e) = r.present(&mut self.pool) {
            eprintln!("ahri: present review: {e}");
            return;
        }
        let surface = r.layer.wl_surface();
        surface.frame(qh, FrameCallbackData(surface.clone()));
        r.layer.commit();
        r.dirty = false;
        r.frame_pending = true;
        if let Some(started) = self.review_opened.take() {
            eprintln!(
                "ahri: review shown in {:?} (render {:?})",
                started.elapsed(),
                render_started.elapsed()
            );
        }
    }

    fn new_layer(
        &self,
        output: Option<&wl_output::WlOutput>,
        keyboard: KeyboardInteractivity,
    ) -> (LayerSurface, WpViewport) {
        let qh = &self.qh;
        let surface = self.compositor.create_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, Ud);
        let layer = self
            .layer_shell
            .create_layer_surface(qh, surface, Layer::Overlay, Some(NAMESPACE), output);
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(keyboard);
        if keyboard == KeyboardInteractivity::None {
            let region = self.compositor.wl_compositor().create_region(qh, Ud);
            layer.wl_surface().set_input_region(Some(&region));
            region.destroy();
        }
        layer.commit();
        (layer, viewport)
    }

    fn close_overlay(&mut self) {
        self.pending_record = None;
        if let Some(ov) = self.overlay.take() {
            ov.viewport.destroy();
            drop(ov.layer);
        }
        for shield in self.shields.drain(..) {
            shield.viewport.destroy();
        }
        self.shrink_pool();
    }

    fn open_shields(&mut self, except: &wl_output::WlOutput, alpha: u8) {
        let others: Vec<_> = self.output_state.outputs().filter(|o| o != except).collect();
        for output in others {
            let (layer, viewport) = self.new_layer(Some(&output), KeyboardInteractivity::None);
            layer.wl_surface().set_input_region(None);
            self.shields.push(Shield {
                output,
                layer,
                viewport,
                alpha,
                buffer: None,
            });
        }
    }

    fn show_shield(&mut self, layer: &LayerSurface, (w, h): (u32, u32)) {
        let Some(shield) = self.shields.iter_mut().find(|s| &s.layer == layer) else {
            return;
        };
        if w == 0 || h == 0 {
            return;
        }
        shield.viewport.set_destination(w as i32, h as i32);
        if shield.buffer.is_none() {
            match self.pool.create_buffer(1, 1, 4, wl_shm::Format::Argb8888) {
                Ok((buffer, canvas)) => {
                    canvas[..4].copy_from_slice(&[0, 0, 0, shield.alpha]);
                    shield.buffer = Some(buffer);
                }
                Err(e) => {
                    eprintln!("ahri: shield buffer: {e}");
                    return;
                }
            }
        }
        let surface = shield.layer.wl_surface();
        if let Some(buffer) = &shield.buffer
            && buffer.attach_to(surface).is_ok()
        {
            surface.damage_buffer(0, 0, 1, 1);
        }
        shield.layer.commit();
    }

    fn reopen_on(&mut self, output: wl_output::WlOutput) {
        let Some(shot) = self.overlay.as_ref().filter(|o| o.untouched()).map(Overlay::is_shot) else {
            return;
        };
        self.close_overlay();
        if let Err(e) = self.wayland.flush() {
            eprintln!("ahri: wayland flush: {e}");
        }
        if shot {
            self.open_shot(Some(output));
        } else {
            self.open_record(Some(output));
        }
    }

    fn redraw(&mut self, qh: &QueueHandle<Self>) {
        let Some(ov) = self.overlay.as_mut() else { return };
        if ov.size.is_none() {
            return;
        }
        if ov.frame_pending {
            ov.dirty = true;
            return;
        }
        let render_started = Instant::now();
        if let Err(e) = ov.present(&mut self.pool) {
            eprintln!("ahri: present: {e}");
            return;
        }
        let surface = ov.layer.wl_surface();
        surface.frame(qh, FrameCallbackData(surface.clone()));
        ov.layer.commit();
        ov.dirty = false;
        ov.frame_pending = true;
        if let Some((started, capture)) = self.opened_at.take() {
            let mode = if ov.is_shot() { "shot" } else { "record" };
            eprintln!(
                "ahri: {mode} overlay shown in {:?} (capture {:?}, configure wait {:?}, render {:?})",
                started.elapsed(),
                capture,
                render_started.duration_since(started).saturating_sub(capture),
                render_started.elapsed()
            );
        }
    }

    fn apply(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Nothing => {}
            Outcome::Redraw => {
                let qh = self.qh.clone();
                self.redraw(&qh);
            }
            Outcome::Close => self.close_overlay(),
            Outcome::Copy => self.copy_shot(),
            Outcome::Record(sel) => self.start_recording(sel),
        }
    }

    fn copy_shot(&mut self) {
        let started = Instant::now();
        let Some(image) = self.overlay.as_ref().and_then(Overlay::export) else {
            return;
        };
        self.close_overlay();
        if let Err(e) = self.wayland.flush() {
            eprintln!("ahri: wayland flush: {e}");
        }
        let png = match draw::encode_png(&image) {
            Ok(png) => png,
            Err(e) => {
                eprintln!("ahri: png: {e}");
                self.notify("Não foi possível gerar o print", &e);
                return;
            }
        };
        let size = png.len();
        match self.set_clipboard(Payload {
            entries: vec![("image/png", png)],
        }) {
            Ok(()) => eprintln!(
                "ahri: copied {}x{} png ({} KiB) in {:?}",
                image.width(),
                image.height(),
                size / 1024,
                started.elapsed()
            ),
            Err((e, payload)) => {
                eprintln!("ahri: clipboard: {e}");
                let png = payload.and_then(|p| p.entries.into_iter().next().map(|(_, b)| b));
                let body = match png.map(|b| record::save_png(&b)) {
                    Some(Ok(path)) => format!(
                        "A área de transferência não respondeu. O print foi salvo em {}",
                        path.display()
                    ),
                    Some(Err(err)) => format!(
                        "A área de transferência não respondeu e o print não pôde ser salvo: {}.",
                        record::explain(&err)
                    ),
                    None => "A área de transferência não respondeu.".to_string(),
                };
                self.notify("Print não copiado", &body);
            }
        }
    }

    fn copy_file(&mut self, path: &std::path::Path) -> Result<(), String> {
        let uri = format!("file://{}", record::encode_path(path));
        self.set_clipboard(Payload {
            entries: vec![
                ("text/uri-list", format!("{uri}\r\n").into_bytes()),
                ("x-special/gnome-copied-files", format!("copy\n{uri}").into_bytes()),
            ],
        })
        .map_err(|(e, _)| e)
    }

    fn set_clipboard(&mut self, payload: Payload) -> Result<(), (String, Option<Payload>)> {
        let qh = self.qh.clone();
        match self.clipboard.as_mut() {
            Some(c) => c.set(payload, &qh),
            None => Err(("clipboard unavailable".into(), Some(payload))),
        }
    }

    fn start_recording(&mut self, sel: Sel) {
        let Some(ov) = self.overlay.as_mut() else { return };
        let output = ov.output.clone().or_else(|| self.output_state.outputs().next());
        let info = output.as_ref().and_then(|o| self.output_state.info(o));
        let pos = info.as_ref().and_then(|i| i.logical_position).unwrap_or((0, 0));
        self.record_output = output.clone();
        let (x0, y0, w, h) = ov.record_box(sel);
        if w < 4 || h < 2 {
            self.close_overlay();
            return;
        }

        let ring = Sel {
            x: x0 as f32,
            y: y0 as f32,
            w: w as f32,
            h: h as f32,
        };
        self.close_overlay();
        let (layer, viewport) = self.new_layer(output.as_ref(), KeyboardInteractivity::None);
        let mut ov = Overlay::new(layer, viewport, Mode::Record);
        ov.arm(ring);
        ov.output = output;
        self.overlay = Some(ov);
        self.pending_record = Some((pos.0 + x0, pos.1 + y0, w as u32, h as u32));
    }

    fn begin_recording(&mut self, (x, y, w, h): (i32, i32, u32, u32)) {
        self.collect_audio_probe();
        match Recording::start(x, y, w, h, self.audio_devices.clone(), self.tx.clone()) {
            Ok(rec) => {
                eprintln!("ahri: recording {w}x{h}+{x}+{y} -> {}", rec.path.display());
                self.recording = Some(rec);
            }
            Err(e) => {
                eprintln!("ahri: {e}");
                self.close_overlay();
                self.notify("Falha na gravação", &e);
            }
        }
    }

    fn set_cursor(&mut self, shape: Shape) {
        if self.cursor != Some(shape) {
            if let Some(dev) = &self.cursor_device {
                dev.set_shape(self.pointer_serial, shape);
            }
            self.cursor = Some(shape);
        }
    }

    fn notify(&self, summary: &str, body: &str) {
        self.send_notification(summary, body, 8000);
    }

    fn confirm(&self, summary: &str, body: &str) {
        self.send_notification(summary, body, 4000);
    }

    fn send_notification(&self, summary: &str, body: &str, timeout: i32) {
        let body = record::sentence(body)
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let (dbus, summary) = (self.dbus.clone(), summary.to_string());
        std::thread::spawn(move || {
            let hints = std::collections::HashMap::from([("desktop-entry", zbus::Variant::from("ahri"))]);
            let sent = zbus::block_on(dbus.call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "Ahri",
                    0u32,
                    "ahri",
                    &summary,
                    &body,
                    Vec::<&str>::new(),
                    hints,
                    timeout,
                ),
            ));
            if let Err(e) = sent {
                eprintln!("ahri: notify: {e}");
            }
        });
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if let Some(r) = self.review.as_mut().filter(|r| r.layer.wl_surface() == surface) {
            r.frame_pending = false;
            if r.dirty {
                self.redraw_review(qh);
            }
            return;
        }
        let Some(ov) = self.overlay.as_mut() else { return };
        if ov.layer.wl_surface() != surface {
            return;
        }
        ov.frame_pending = false;
        if ov.dirty || ov.pointer_pending() {
            self.redraw(qh);
        } else if let Some(region) = self.pending_record.take() {
            self.begin_recording(region);
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        let Some(ov) = self.overlay.as_mut().filter(|o| o.layer.wl_surface() == surface) else {
            return;
        };
        ov.output = Some(output.clone());
        if ov.takes_keys() && self.shields.is_empty() {
            let alpha = if ov.is_shot() { 255 - draw::DIM as u8 } else { 90 };
            self.open_shields(output, alpha);
        }
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if self.overlay.as_ref().is_some_and(|o| &o.layer == layer) {
            self.close_overlay();
        }
        if let Some(r) = self.review.as_mut().filter(|r| &r.layer == layer) {
            let kept = r.review.keep();
            self.close_review();
            self.notify(
                "Gravação guardada",
                &format!("O painel foi fechado. O vídeo está em {}.", kept.display()),
            );
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        cfg: LayerSurfaceConfigure,
        _: u32,
    ) {
        if self.shields.iter().any(|s| &s.layer == layer) {
            self.show_shield(layer, cfg.new_size);
            return;
        }
        if let Some(r) = self.review.as_mut().filter(|r| &r.layer == layer) {
            r.configured = true;
            r.frame_pending = false;
            r.dirty = true;
            self.redraw_review(qh);
            return;
        }
        let Some(ov) = self.overlay.as_mut().filter(|o| &o.layer == layer) else {
            return;
        };
        let (w, h) = cfg.new_size;
        if w == 0 || h == 0 {
            return;
        }
        ov.configure(w, h);
        ov.frame_pending = false;
        self.redraw(qh);
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if let Some(clip) = self.clipboard.as_mut() {
            clip.set_seat(&seat, qh);
        }
    }

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if let Some(clip) = self.clipboard.as_mut() {
            clip.set_seat(&seat, qh);
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            let repeat = Box::new(|app: &mut App, _: &wl_keyboard::WlKeyboard, event: KeyEvent| app.key(event, true));
            self.keyboard = self
                .seat_state
                .get_keyboard_with_repeat(qh, &seat, None, self.loop_handle.clone(), repeat)
                .ok();
        }
        if capability == Capability::Pointer
            && self.pointer.is_none()
            && let Ok(pointer) = self.seat_state.get_pointer(qh, &seat)
        {
            self.cursor_device = self.cursor_shape.as_ref().map(|m| m.get_shape_device(&pointer, qh));
            self.pointer = Some(pointer);
        }
    }

    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, capability: Capability) {
        if capability == Capability::Keyboard
            && let Some(k) = self.keyboard.take()
        {
            k.release();
        }
        if capability == Capability::Pointer {
            if let Some(d) = self.cursor_device.take() {
                d.destroy();
            }
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        if let Some(r) = self.review.as_mut().filter(|r| r.layer.wl_surface() == surface) {
            let outcome = r.review.focus_gained();
            self.apply_review(outcome);
        }
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(r) = self.review.as_mut().filter(|r| r.layer.wl_surface() == surface) {
            let outcome = r.review.focus_lost();
            self.apply_review(outcome);
        }
        if let Some(ov) = self.overlay.as_mut() {
            ov.set_space(false);
        }
        self.cursor = None;
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.key(event, false);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.key(event, true);
    }
    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        if let Some(ov) = self.overlay.as_mut() {
            if event.keysym == Keysym::space {
                let shape = ov.set_space(false);
                self.set_cursor(shape);
            }
        } else if let Some(r) = self.review.as_mut() {
            let outcome = r.review.key_released(keypad(event.keysym, false));
            self.apply_review(outcome);
        }
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        let shift = modifiers.shift != self.modifiers.shift;
        self.modifiers = modifiers;
        if shift && let Some(ov) = self.overlay.as_mut() {
            let outcome = ov.shift_changed(modifiers.shift);
            self.apply(outcome);
        }
    }
}

impl App {
    fn key(&mut self, mut event: KeyEvent, repeat: bool) {
        event.keysym = keypad(event.keysym, self.overlay.is_some());
        let ctrl = self.modifiers.ctrl;
        let repeatable = matches!(event.keysym, Keysym::Left | Keysym::Right)
            || (ctrl && matches!(event.keysym, Keysym::z | Keysym::Z));
        if repeat && !repeatable {
            return;
        }
        let Some(ov) = self.overlay.as_mut() else {
            if let Some(r) = self.review.as_mut() {
                let outcome = r.review.key(event.keysym, ctrl, self.modifiers.shift, repeat);
                self.apply_review(outcome);
            }
            return;
        };
        let outcome = match event.keysym {
            _ if !ov.takes_keys() => Outcome::Nothing,
            Keysym::Escape => ov.escape(),
            Keysym::space => {
                let shape = ov.set_space(true);
                self.set_cursor(shape);
                return;
            }
            Keysym::c | Keysym::C if ctrl && ov.is_shot() => Outcome::Copy,
            Keysym::Return if ov.is_shot() => Outcome::Copy,
            Keysym::z | Keysym::Z if ctrl => ov.undo(),
            Keysym::a | Keysym::A if !ctrl => ov.set_tool(Tool::Draw),
            Keysym::d | Keysym::D if !ctrl => ov.set_tool(Tool::Arrow),
            Keysym::q | Keysym::Q if !ctrl => ov.set_tool(Tool::Rect),
            Keysym::e | Keysym::E if !ctrl => ov.set_tool(Tool::Ellipse),
            k if !ctrl && ov.is_shot() && (Keysym::_1.raw()..=Keysym::_9.raw()).contains(&k.raw()) => {
                ov.number((k.raw() - Keysym::_0.raw()) as usize)
            }
            Keysym::c | Keysym::C if !ctrl && ov.is_shot() => ov.next_color(),
            Keysym::p | Keysym::P if !ctrl => ov.toggle_pointer(),
            _ => Outcome::Nothing,
        };
        self.apply(outcome);
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if let Some(r) = self.review.as_mut().filter(|r| r.layer.wl_surface() == &event.surface) {
                let (x, y) = (
                    event.position.0 as f32 / review::ZOOM,
                    event.position.1 as f32 / review::ZOOM,
                );
                let outcome = match event.kind {
                    PointerEventKind::Enter { serial } => {
                        self.pointer_serial = serial;
                        self.cursor = None;
                        review::Outcome::Nothing
                    }
                    PointerEventKind::Motion { .. } => r.review.motion(x, y),
                    PointerEventKind::Leave { .. } => r.review.leave(),
                    PointerEventKind::Press { button: BTN_LEFT, .. } => r.review.press(x, y),
                    PointerEventKind::Release { button: BTN_LEFT, .. } => r.review.release(),
                    _ => review::Outcome::Nothing,
                };
                let shape = r.review.cursor_at(x, y);
                self.set_cursor(shape);
                self.apply_review(outcome);
                continue;
            }
            if let Some(output) = self
                .shields
                .iter()
                .find(|s| s.layer.wl_surface() == &event.surface)
                .map(|s| s.output.clone())
            {
                match event.kind {
                    PointerEventKind::Enter { serial } => {
                        self.pointer_serial = serial;
                        self.cursor = None;
                        self.set_cursor(Shape::Default);
                    }
                    PointerEventKind::Press { button: BTN_LEFT, .. } => {
                        self.reopen_on(output);
                        return;
                    }
                    _ => {}
                }
                continue;
            }
            let Some(ov) = self.overlay.as_mut().filter(|o| o.layer.wl_surface() == &event.surface) else {
                continue;
            };
            let p = ov.to_buffer(event.position);
            let outcome = match event.kind {
                PointerEventKind::Enter { serial } => {
                    self.pointer_serial = serial;
                    self.cursor = None;
                    Outcome::Nothing
                }
                PointerEventKind::Motion { .. } => ov.motion(p, self.modifiers.shift),
                PointerEventKind::Press { button: BTN_LEFT, .. } => ov.press(p),
                PointerEventKind::Release { button: BTN_LEFT, .. } => ov.release(),
                _ => Outcome::Nothing,
            };
            let shape = ov.cursor_at(p);
            self.set_cursor(shape);
            self.apply(outcome);
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl Dispatch2<WpViewporter, App> for Ud {
    fn event(
        &self,
        _: &mut App,
        _: &WpViewporter,
        _: <WpViewporter as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<WpViewport, App> for Ud {
    fn event(
        &self,
        _: &mut App,
        _: &WpViewport,
        _: <WpViewport as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<wl_region::WlRegion, App> for Ud {
    fn event(
        &self,
        _: &mut App,
        _: &wl_region::WlRegion,
        _: <wl_region::WlRegion as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

delegate_registry!(App);

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_dispatch2!(App);

fn keypad(key: Keysym, overlay: bool) -> Keysym {
    let digit = |n: u32| Keysym::new(Keysym::_0.raw() + n);
    let kp = key.raw().wrapping_sub(Keysym::KP_0.raw());
    match key {
        _ if kp <= 9 => digit(kp),
        Keysym::KP_Enter => Keysym::Return,
        Keysym::KP_End if overlay => digit(1),
        Keysym::KP_Down if overlay => digit(2),
        Keysym::KP_Next if overlay => digit(3),
        Keysym::KP_Left if overlay => digit(4),
        Keysym::KP_Begin if overlay => digit(5),
        Keysym::KP_Right if overlay => digit(6),
        Keysym::KP_Home if overlay => digit(7),
        Keysym::KP_Up if overlay => digit(8),
        Keysym::KP_Prior if overlay => digit(9),
        Keysym::KP_Left => Keysym::Left,
        Keysym::KP_Right => Keysym::Right,
        Keysym::KP_Up => Keysym::Up,
        Keysym::KP_Down => Keysym::Down,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keypad_works_with_numlock_off() {
        assert_eq!(keypad(Keysym::KP_End, true), Keysym::_1);
        assert_eq!(keypad(Keysym::KP_Begin, true), Keysym::_5);
        assert_eq!(keypad(Keysym::KP_Prior, true), Keysym::_9);
        assert_eq!(keypad(Keysym::KP_7, true), Keysym::_7);
        assert_eq!(keypad(Keysym::a, true), Keysym::a);
        assert_eq!(keypad(Keysym::KP_Left, false), Keysym::Left);
        assert_eq!(keypad(Keysym::KP_Down, false), Keysym::Down);
        assert_eq!(keypad(Keysym::KP_2, false), Keysym::_2);
        assert_eq!(keypad(Keysym::KP_End, false), Keysym::KP_End);
        assert_eq!(keypad(Keysym::KP_Enter, false), Keysym::Return);
    }
}
