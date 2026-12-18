mod config;
mod desktop;
mod displays;
mod engine;
mod login;
mod permission;
mod playhead;
mod server;
mod skylight;
mod tray;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Parser;
use objc2::MainThreadMarker;
use phenidate_analysis::Config;
use phenidate_capture::Source;
use phenidate_protocol::{AudioAccess, DisplayInfo, Event, Request, Settings};
use phenidate_render::{Input, Renderer, timeline_seconds};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};

use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS, MonitorHandleExtMacOS};
use winit::window::{Window, WindowId};

use engine::{Engine, Shared};
use server::UserEvent;

struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

struct Output {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// Shown above the lock screen while the session is locked, hidden otherwise.
    lock: bool,
    /// Fully covered by other windows; nothing to draw until it becomes visible.
    occluded: bool,
    next_frame: Instant,
    last_render: Option<Instant>,
}

/// Rendering pauses only after the timeline has scrolled empty; a lower frame rate
/// while it still moves looks like stutter.
const QUIET_DB: f32 = -60.0;
const QUIET_MARGIN: Duration = Duration::from_secs(1);
/// How often a paused daemon checks whether sound is back.
const IDLE_POLL: Duration = Duration::from_millis(100);
const AUDIO_RETRY: Duration = Duration::from_secs(5);

#[derive(Default)]
struct RenderStats {
    frames: u32,
    busy: Duration,
    worst: Duration,
    since: Option<Instant>,
    lead: f64,
    /// Time between frame starts of one window, in seconds; a frame that misses its
    /// refresh shows up as a long gap.
    gaps: Vec<f32>,
}

impl RenderStats {
    fn record(&mut self, gap: Option<Duration>, busy: Duration, lead: f64) {
        self.lead = lead;
        // Longer gaps are pauses (silence, hidden), not missed refreshes.
        if let Some(gap) = gap.filter(|g| *g < Duration::from_millis(250)) {
            self.gaps.push(gap.as_secs_f32());
        }
        let since = *self.since.get_or_insert_with(Instant::now);
        self.frames += 1;
        self.busy += busy;
        self.worst = self.worst.max(busy);
        let window = since.elapsed();
        if window >= Duration::from_secs(10) {
            let mean = self.gaps.iter().sum::<f32>() / self.gaps.len().max(1) as f32;
            let long = self.gaps.iter().filter(|&&g| g > mean * 1.4).count();
            log::debug!(
                "render: {:.1} fps, cpu {:.2} ms avg / {:.2} ms max per frame, {long} long \
                 frame gaps, audio lead {:.1} ms",
                self.frames as f64 / window.as_secs_f64(),
                self.busy.as_secs_f64() * 1000.0 / self.frames as f64,
                self.worst.as_secs_f64() * 1000.0,
                self.lead * 1000.0,
            );
            *self = Self::default();
        }
    }
}

struct App {
    gpu: Option<Gpu>,
    renderer: Option<Renderer>,
    outputs: Vec<Output>,
    shared: Arc<Mutex<Shared>>,
    engine: Option<Engine>,
    settings: Settings,
    source_label: String,
    desktop_level: bool,
    /// `--windowed`: a foreground run that ignores `settings.windowed` and quits on close.
    cli_windowed: bool,
    audio_access: AudioAccess,
    /// Overrides `settings.display` for this run only (from `--display`).
    display_override: Option<String>,
    proxy: winit::event_loop::EventLoopProxy<UserEvent>,
    tray: Option<tray::Tray>,
    lock_space: Option<skylight::LockSpace>,
    /// Real session lock state from the watcher.
    locked: bool,
    /// A preview is showing the lock view while unlocked; the id ends only that preview.
    preview: Option<u64>,
    preview_seq: u64,
    quiet_since: Option<Instant>,
    playhead: playhead::Playhead,
    /// Silent long enough that nothing on screen moves; rendering is paused.
    idle: bool,
    /// `--autostart` can change this from another process.
    tray_login: bool,
    stats: RenderStats,
    display_layout: Vec<(u32, [i64; 4])>,
    pending_layout: Option<Vec<(u32, [i64; 4])>>,
    engine_started: Instant,
}

impl Gpu {
    fn new(instance: wgpu::Instance, compatible: &wgpu::Surface<'_>) -> Result<Self> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(compatible),
            ..Default::default()
        }))?;
        log::info!("adapter: {}", adapter.get_info().name);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
        })
    }

    fn output(&self, window: Arc<Window>, surface: wgpu::Surface<'static>) -> Output {
        let size = window.inner_size();
        let caps = surface.get_capabilities(&self.adapter);
        // Colours are authored in sRGB and blended as such.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&self.device, &config);
        Output {
            window,
            surface,
            config,
            lock: false,
            occluded: false,
            next_frame: Instant::now(),
            last_render: None,
        }
    }
}

impl App {
    fn create_outputs(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        self.display_layout = displays::layout();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::METAL,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let monitors: Vec<_> = if self.desktop_level || self.display_override.is_some() {
            let mtm = MainThreadMarker::new().context("event loop runs on the main thread")?;
            let setting = self
                .display_override
                .as_deref()
                .unwrap_or(&self.settings.display);
            let all = displays::list(mtm);
            let mut wanted = displays::select(setting, &all);
            if wanted.is_empty() {
                wanted = displays::fallback(&all, displays::main_display());
                log::warn!(
                    "display {setting:?} is not connected; using {:?} until it returns",
                    all.iter()
                        .find(|d| wanted.contains(&d.id))
                        .map(|d| d.name.as_str())
                );
            }
            let mut monitors: Vec<_> = event_loop
                .available_monitors()
                .filter(|m| wanted.contains(&m.native_id()))
                .collect();
            if !self.desktop_level {
                monitors.truncate(1);
            }
            monitors
        } else {
            event_loop.primary_monitor().into_iter().collect()
        };
        let lock_monitors = if self.desktop_level && self.settings.lock_screen {
            if self.lock_space.is_none() {
                match skylight::LockSpace::new() {
                    Ok(space) => self.lock_space = Some(space),
                    Err(e) => log::warn!("lock screen rendering unavailable: {e:#}"),
                }
            }
            if self.lock_space.is_some() {
                monitors.clone()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        for monitor in lock_monitors {
            let attrs = Window::default_attributes()
                .with_title("phenidate lock screen")
                .with_decorations(false)
                .with_position(monitor.position())
                .with_inner_size(monitor.size())
                .with_visible(false);
            let window = Arc::new(event_loop.create_window(attrs)?);
            desktop::prepare_lock_window(&window)?;
            self.add_output(&instance, window, true)?;
        }
        for monitor in monitors {
            let mut attrs = Window::default_attributes().with_title("phenidate");
            if self.desktop_level {
                attrs = attrs
                    .with_decorations(false)
                    .with_position(monitor.position())
                    .with_inner_size(monitor.size());
            } else {
                let scale = monitor.scale_factor();
                let logical = monitor.size().to_logical::<f64>(scale);
                let origin = monitor.position().to_logical::<f64>(scale);
                attrs = attrs
                    .with_inner_size(winit::dpi::LogicalSize::new(
                        logical.width * 0.9,
                        logical.height * 0.85,
                    ))
                    .with_position(winit::dpi::LogicalPosition::new(
                        origin.x + logical.width * 0.05,
                        origin.y + logical.height * 0.07,
                    ));
            }
            let window =
                Arc::new(event_loop.create_window(attrs.with_visible(self.settings.enabled))?);
            if self.desktop_level {
                desktop::pin_to_desktop(&window)?;
            }
            log::info!(
                "output: {:?} @ {:?} mHz",
                window.inner_size(),
                monitor.refresh_rate_millihertz()
            );
            self.add_output(&instance, window, false)?;
        }
        self.update_lock_windows();
        Ok(())
    }

    fn add_output(
        &mut self,
        instance: &wgpu::Instance,
        window: Arc<Window>,
        lock: bool,
    ) -> Result<()> {
        let gpu_instance = self.gpu.as_ref().map_or(instance, |g| &g.instance);
        let surface = gpu_instance
            .create_surface(window.clone())
            .context("create surface")?;
        if self.gpu.is_none() {
            self.gpu = Some(Gpu::new(instance.clone(), &surface)?);
        }
        let gpu = self.gpu.as_ref().expect("gpu initialised above");
        let mut output = gpu.output(window, surface);
        output.lock = lock;
        if self.renderer.is_none() {
            self.renderer = Some(Renderer::new(&gpu.device, &gpu.queue, output.config.format));
        }
        self.outputs.push(output);
        Ok(())
    }

    fn lock_view_active(&self) -> bool {
        self.locked || self.preview.is_some()
    }

    fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
        self.update_lock_windows();
    }

    fn start_preview(&mut self) {
        if self.lock_space.is_none() {
            log::warn!("lock screen preview unavailable: enable \"show on lock screen\" first");
            return;
        }
        self.preview_seq += 1;
        let id = self.preview_seq;
        self.preview = Some(id);
        self.update_lock_windows();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(5));
            let _ = proxy.send_event(UserEvent::PreviewEnd(id));
        });
    }

    /// Hiding never depends on SkyLight results; a stuck lock window covers the desktop.
    fn update_lock_windows(&mut self) {
        let active = self.lock_view_active();
        let space = self.lock_space.as_ref();
        for out in self.outputs.iter().filter(|o| o.lock) {
            let number = match desktop::window_number(&out.window) {
                Ok(n) => n,
                Err(e) => {
                    log::warn!("lock window has no window number: {e:#}");
                    continue;
                }
            };
            if active && let Some(space) = space {
                space.add_window(number);
                if let Err(e) = desktop::order_front(&out.window) {
                    log::warn!("showing lock window failed: {e:#}");
                }
                out.window.request_redraw();
            } else {
                if let Some(space) = space {
                    space.remove_window(number);
                }
                if let Err(e) = desktop::set_shown(&out.window, false) {
                    log::warn!("hiding lock window failed: {e:#}");
                }
            }
        }
        if !active {
            for out in self.outputs.iter().filter(|o| !o.lock) {
                out.window.request_redraw();
            }
        }
    }

    /// Desktop windows pause while locked; the lock screen covers them.
    fn should_render(&self, out: &Output) -> bool {
        self.settings.enabled
            && !out.occluded
            && if out.lock {
                self.lock_view_active()
            } else {
                !(self.locked && self.lock_space.is_some() && self.settings.lock_screen)
            }
    }

    fn frame_interval(&self) -> Duration {
        Duration::from_secs_f64(1.0 / self.settings.max_fps.clamp(1, 240) as f64)
    }

    /// Tracks when the audio went silent; returns true once rendering can pause.
    fn update_idle(&mut self) -> bool {
        let Ok(shared) = self.shared.lock() else {
            return false;
        };
        let stale = shared.latest_at.elapsed() > Duration::from_secs(1);
        let silent = stale || shared.history.latest().is_none_or(|f| f.peak_db < QUIET_DB);
        drop(shared);
        if !silent {
            self.quiet_since = None;
            return false;
        }
        let since = *self.quiet_since.get_or_insert_with(Instant::now);
        let frame_rate = self
            .engine
            .as_ref()
            .map_or(Config::new(48_000.0).frame_rate(), |e| {
                e.config.frame_rate()
            });
        let empty_after = Duration::from_secs_f32(timeline_seconds(frame_rate)) + QUIET_MARGIN;
        since.elapsed() >= empty_after
    }

    fn render(&mut self, id: WindowId) {
        let (Some(gpu), Some(renderer)) = (&self.gpu, &mut self.renderer) else {
            return;
        };
        let Some(out) = self.outputs.iter_mut().find(|o| o.window.id() == id) else {
            return;
        };
        let frame = match out.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                out.surface.configure(&gpu.device, &out.config);
                return;
            }
            // Occluded and timed-out surfaces are routine (covered windows, display
            // asleep while locked); reconfiguring would not help and costs a lot.
            other => {
                log::debug!("surface unavailable: {other:?}");
                return;
            }
        };
        // Measured after acquiring the drawable so vsync waits don't count as work.
        let started = Instant::now();
        let view = frame.texture.create_view(&Default::default());
        let config = self
            .engine
            .as_ref()
            .map_or_else(|| Config::new(48_000.0), |e| e.config.clone());
        let frame_rate = config.frame_rate();
        {
            let shared = self.shared.lock().expect("analysis state poisoned");
            renderer.ingest(&gpu.queue, &shared.history);
            let latest = shared.history.latest().map_or(0.0, |f| f.time);
            let bpm = shared.history.latest().map_or(0.0, |f| f.tempo.bpm);
            if let Some(tray) = &mut self.tray {
                tray.set_title(&if bpm > 0.0 {
                    format!("{bpm:.0}")
                } else {
                    String::new()
                });
            }
            let shown = self
                .playhead
                .at(Instant::now(), latest, shared.latest_at, shared.burst);
            let latency = self.settings.latency_ms.max(0.0) as f64 / 1000.0;
            let input = Input {
                history: &shared.history,
                trends: &shared.trends,
                now: shown - latency,
                frame_rate,
                config: &config,
                source: &self.source_label,
                brightness: self.settings.brightness,
                panels: &self.settings.panels,
            };
            renderer.render(
                &gpu.device,
                &gpu.queue,
                &view,
                [out.config.width, out.config.height],
                out.window.scale_factor() as f32,
                &input,
            );
        }
        out.window.pre_present_notify();
        gpu.queue.present(frame);
        let gap = out.last_render.replace(started).map(|last| started - last);
        self.stats
            .record(gap, started.elapsed(), self.playhead.lead());
    }
}

impl App {
    /// Display changes must hold for one tick, so a plug or lid close rebuilds once.
    fn tick(&mut self, event_loop: &ActiveEventLoop) {
        if login::enabled() != self.tray_login {
            self.sync_tray();
        }
        if self.desktop_level {
            let layout = displays::layout();
            if layout == self.display_layout {
                self.pending_layout = None;
            } else if self.pending_layout.as_ref() == Some(&layout) {
                log::info!(
                    "display layout changed ({} active), rebuilding windows",
                    layout.len()
                );
                self.pending_layout = None;
                self.outputs.clear();
                if let Err(e) = self.create_outputs(event_loop) {
                    log::error!("recreating windows failed: {e:#}");
                }
                self.sync_tray();
            } else {
                self.pending_layout = Some(layout);
            }
        }

        if self.engine_started.elapsed() < AUDIO_RETRY {
            return;
        }
        match &self.engine {
            None => {
                log::info!("retrying audio capture for {:?}", self.settings.source);
                self.start_engine();
            }
            Some(engine) if !engine.is_healthy() => {
                log::warn!("audio tap is gone or changed format, restarting capture");
                self.start_engine();
            }
            // A per-app tap only covers the processes that existed when it was created;
            // apps like Firefox start new audio processes per tab.
            Some(engine) => {
                if let (Source::BundlePrefixes(prefixes), _) = parse_source(&self.settings.source)
                    && let Ok(now) = phenidate_capture::matching_processes(&prefixes)
                    && !now.is_empty()
                    && now != engine.processes()
                {
                    log::info!(
                        "audio processes for {:?} changed, re-tapping",
                        self.settings.source
                    );
                    self.start_engine();
                }
            }
        }
    }

    fn start_engine(&mut self) {
        self.engine_started = Instant::now();
        self.engine = None;
        let (source, label) = parse_source(&self.settings.source);
        self.source_label = label;
        match Engine::start(&source, self.shared.clone()) {
            Ok(engine) => self.engine = Some(engine),
            Err(e) => log::error!("audio capture failed for {:?}: {e:#}", self.settings.source),
        }
    }

    /// Restarts capture on a grant: a tap created without access stays silent.
    fn set_audio_access(&mut self, access: AudioAccess) {
        if access == self.audio_access {
            return;
        }
        log::info!("system audio access: {access:?}");
        self.audio_access = access;
        self.sync_tray();
        if access == AudioAccess::Granted {
            self.start_engine();
        }
    }

    /// Prompts if access was never decided; macOS won't prompt again after a denial,
    /// so this opens System Settings instead.
    fn ask_audio_access(&mut self) -> Result<()> {
        match self.audio_access {
            AudioAccess::Granted => Ok(()),
            AudioAccess::Denied => permission::open_system_settings(),
            AudioAccess::Unknown => {
                let proxy = self.proxy.clone();
                permission::request(move |granted| {
                    let _ = proxy.send_event(UserEvent::AudioAccess(if granted {
                        AudioAccess::Granted
                    } else {
                        AudioAccess::Denied
                    }));
                })
            }
        }
    }

    fn set_windowed(&mut self, event_loop: &ActiveEventLoop, windowed: bool) -> Result<()> {
        self.desktop_level = !windowed;
        desktop::set_dock_icon(windowed)?;
        self.outputs.clear();
        self.create_outputs(event_loop)?;
        if windowed && let Some(out) = self.outputs.iter().find(|o| !o.lock) {
            out.window.focus_window();
        }
        Ok(())
    }

    fn display_infos(&self) -> Vec<DisplayInfo> {
        MainThreadMarker::new()
            .map(|mtm| {
                let focused = displays::focused();
                displays::list(mtm)
                    .into_iter()
                    .map(|d| DisplayInfo {
                        focused: Some(d.id) == focused,
                        stable_id: d.stable_id,
                        name: d.name,
                        builtin: d.builtin,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn state_event(&self) -> Event {
        Event::State {
            settings: self.settings.clone(),
            displays: self.display_infos(),
            launch_at_login: login::enabled(),
            audio_access: self.audio_access,
        }
    }

    fn sync_tray(&mut self) {
        let displays = self.display_infos();
        let login = login::enabled();
        self.tray_login = login;
        if let Some(tray) = &mut self.tray {
            tray.sync(&self.settings, &displays, login, self.audio_access);
        }
    }

    fn menu_action(&mut self, event_loop: &ActiveEventLoop, action: tray::Action) -> Result<()> {
        use tray::{Action, PanelKind};
        let mut s = self.settings.clone();
        match action {
            Action::ToggleEnabled => s.enabled = !s.enabled,
            Action::Here => s.display = "focused".into(),
            Action::Display(d) => s.display = d,
            Action::Brightness(b) => s.brightness = b,
            Action::Source(src) => s.source = src,
            Action::LockScreen => s.lock_screen = !s.lock_screen,
            Action::PreviewLockScreen => {
                self.start_preview();
                return Ok(());
            }
            Action::Panel(kind) => {
                let p = &mut s.panels;
                let flag = match kind {
                    PanelKind::Spectrum => &mut p.spectrum,
                    PanelKind::Instruments => &mut p.instruments,
                    PanelKind::Timeline => &mut p.timeline,
                    PanelKind::Trends => &mut p.trends,
                };
                *flag = !*flag;
            }
            Action::OpenSettings => {
                let exe = std::env::current_exe()?;
                let settings_bin = exe.with_file_name("phenidate-settings");
                std::process::Command::new(&settings_bin)
                    .spawn()
                    .with_context(|| format!("start {}", settings_bin.display()))?;
                return Ok(());
            }
            Action::Windowed => s.windowed = !s.windowed,
            Action::AudioAccess => {
                self.ask_audio_access()?;
                return Ok(());
            }
            Action::LaunchAtLogin(enable) => {
                login::set(enable)?;
                self.sync_tray();
                return Ok(());
            }
            Action::Quit => {
                event_loop.exit();
                return Ok(());
            }
        }
        self.apply(event_loop, s)
    }

    fn apply(&mut self, event_loop: &ActiveEventLoop, mut new: Settings) -> Result<()> {
        new.brightness = new.brightness.clamp(0.05, 1.0);
        if new.display.eq_ignore_ascii_case("focused") {
            let mtm = MainThreadMarker::new().context("main thread")?;
            let all = displays::list(mtm);
            let id = displays::focused().context("no focused display found")?;
            new.display = all
                .into_iter()
                .find(|d| d.id == id)
                .map(|d| d.stable_id)
                .context("focused display not in display list")?;
        }
        let old = std::mem::replace(&mut self.settings, new);
        if old.source != self.settings.source {
            self.start_engine();
        }
        let display_changed =
            old.display != self.settings.display && self.display_override.is_none();
        if old.windowed != self.settings.windowed && !self.cli_windowed {
            self.set_windowed(event_loop, self.settings.windowed)?;
        } else if display_changed || old.lock_screen != self.settings.lock_screen {
            self.outputs.clear();
            self.create_outputs(event_loop)?;
        }
        if old.enabled != self.settings.enabled {
            for out in self.outputs.iter().filter(|o| !o.lock) {
                if self.desktop_level {
                    desktop::set_shown(&out.window, self.settings.enabled)?;
                } else {
                    out.window.set_visible(self.settings.enabled);
                }
                if self.settings.enabled {
                    out.window.request_redraw();
                }
            }
        }
        config::save(&self.settings)?;
        self.sync_tray();
        Ok(())
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Request(Request::GetState, reply) => {
                let _ = reply.send(self.state_event());
            }
            UserEvent::Request(Request::Update { settings }, reply) => {
                if let Err(e) = self.apply(event_loop, settings) {
                    log::warn!("applying settings failed: {e:#}");
                    let _ = reply.send(Event::Error {
                        message: format!("{e:#}"),
                    });
                }
                let _ = reply.send(self.state_event());
            }
            UserEvent::Request(Request::Quit, _) => {
                log::info!("quit requested");
                event_loop.exit();
            }
            UserEvent::Request(Request::Subscribe, _) => {}
            UserEvent::Request(Request::SetLaunchAtLogin { enabled }, reply) => {
                if let Err(e) = login::set(enabled) {
                    log::warn!("changing launch at login failed: {e:#}");
                    let _ = reply.send(Event::Error {
                        message: format!("{e:#}"),
                    });
                }
                self.sync_tray();
                let _ = reply.send(self.state_event());
            }
            UserEvent::Request(Request::RequestAudioAccess, reply) => {
                if let Err(e) = self.ask_audio_access() {
                    let _ = reply.send(Event::Error {
                        message: format!("{e:#}"),
                    });
                }
                let _ = reply.send(self.state_event());
            }
            UserEvent::Request(Request::OpenAudioSettings, reply) => {
                if let Err(e) = permission::open_system_settings() {
                    let _ = reply.send(Event::Error {
                        message: format!("{e:#}"),
                    });
                }
            }
            UserEvent::AudioAccess(access) => self.set_audio_access(access),
            UserEvent::Request(Request::PreviewLockScreen, reply) => {
                self.start_preview();
                let _ = reply.send(self.state_event());
            }
            UserEvent::PreviewEnd(id) => {
                if self.preview == Some(id) {
                    self.preview = None;
                    self.update_lock_windows();
                }
            }
            UserEvent::Tick => self.tick(event_loop),
            UserEvent::Locked(locked) => {
                log::info!("session {}", if locked { "locked" } else { "unlocked" });
                self.set_locked(locked);
            }
            UserEvent::Menu(id) => {
                let action = self.tray.as_ref().and_then(|t| t.action(&id));
                if let Some(action) = action
                    && let Err(e) = self.menu_action(event_loop, action)
                {
                    log::warn!("menu action failed: {e:#}");
                    // Re-sync so check marks reflect the state that is actually in effect.
                    self.sync_tray();
                }
            }
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.outputs.is_empty()
            && let Err(e) = self.create_outputs(event_loop)
        {
            log::error!("failed to create outputs: {e:#}");
            event_loop.exit();
        }
        if self.tray.is_none() {
            let displays = self.display_infos();
            match tray::Tray::new(
                self.proxy.clone(),
                &self.settings,
                &displays,
                login::enabled(),
                self.audio_access,
            ) {
                Ok(tray) => self.tray = Some(tray),
                Err(e) => log::warn!("menu bar icon unavailable: {e:#}"),
            }
        }
    }

    /// Paces redraws per output instead of redrawing as fast as vsync allows.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let was_idle = self.idle;
        self.idle = self.update_idle();
        if self.idle && !was_idle {
            log::debug!("silent, pausing rendering");
        }
        if self.idle {
            event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(now + IDLE_POLL));
            return;
        }
        if was_idle {
            log::debug!("sound is back, resuming rendering");
            for out in &mut self.outputs {
                out.next_frame = now;
            }
        }
        let mut wake: Option<Instant> = None;
        // Waking slightly early lets the frame catch the vsync it is aimed at.
        let slack = Duration::from_millis(3);
        for out in self.outputs.iter().filter(|o| self.should_render(o)) {
            if out.next_frame <= now + slack {
                out.window.request_redraw();
            } else {
                wake = Some(wake.map_or(out.next_frame, |w| w.min(out.next_frame)));
            }
        }
        event_loop.set_control_flow(match wake {
            Some(at) => winit::event_loop::ControlFlow::WaitUntil(at),
            None => winit::event_loop::ControlFlow::Wait,
        });
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested if self.cli_windowed => event_loop.exit(),
            // The daemon keeps running in the menu bar; "Show visualizer" reopens it.
            WindowEvent::CloseRequested => {
                let mut s = self.settings.clone();
                s.enabled = false;
                if let Err(e) = self.apply(event_loop, s) {
                    log::warn!("hiding the window failed: {e:#}");
                }
            }
            WindowEvent::Resized(size) => {
                if let (Some(gpu), Some(out)) = (
                    &self.gpu,
                    self.outputs.iter_mut().find(|o| o.window.id() == id),
                ) {
                    out.config.width = size.width.max(1);
                    out.config.height = size.height.max(1);
                    out.surface.configure(&gpu.device, &out.config);
                }
            }
            WindowEvent::Occluded(occluded) => {
                if let Some(out) = self.outputs.iter_mut().find(|o| o.window.id() == id) {
                    log::debug!("window {id:?} occluded: {occluded}");
                    out.occluded = occluded;
                    if !occluded {
                        out.next_frame = Instant::now();
                        out.window.request_redraw();
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                let render = self
                    .outputs
                    .iter()
                    .find(|o| o.window.id() == id)
                    .is_some_and(|o| self.should_render(o));
                if !render {
                    return;
                }
                self.render(id);
                // One-off redraws while paused (settings change, window uncovered) must
                // not restart the vsync loop; `about_to_wait` resumes it on sound.
                if self.idle {
                    return;
                }
                let interval = self.frame_interval();
                let Some(out) = self.outputs.iter_mut().find(|o| o.window.id() == id) else {
                    return;
                };
                let refresh = out
                    .window
                    .current_monitor()
                    .and_then(|m| m.refresh_rate_millihertz())
                    .map_or(Duration::from_millis(16), |mhz| {
                        Duration::from_secs_f64(1000.0 / mhz as f64)
                    });
                // Whole refreshes per frame: 60 fps on a 100 Hz display would alternate
                // between one and two refreshes per frame, which scrolls with a judder.
                let refreshes = (interval.as_secs_f64() / refresh.as_secs_f64() - 0.1)
                    .ceil()
                    .max(1.0) as u32;
                if refreshes == 1 {
                    // At or above the display rate: let vsync pace frames; timers would
                    // drift against it and drop to uneven ~45 fps.
                    out.next_frame = Instant::now();
                    out.window.request_redraw();
                } else {
                    // Fixed cadence, so render time does not stretch the interval.
                    let interval = refresh * refreshes;
                    let now = Instant::now();
                    out.next_frame += interval;
                    if out.next_frame + interval < now {
                        out.next_frame = now + interval;
                    }
                }
            }
            _ => {}
        }
    }
}

fn parse_source(setting: &str) -> (Source, String) {
    match setting.trim().to_ascii_lowercase().as_str() {
        "" | "system" | "all" => (Source::System, "source: system audio".into()),
        "firefox" => (
            Source::BundlePrefixes(vec!["org.mozilla.firefox".into()]),
            "source: firefox".into(),
        ),
        _ => (
            Source::BundlePrefixes(vec![setting.trim().to_string()]),
            format!("source: {}", setting.trim()),
        ),
    }
}

/// Audio-reactive desktop background.
#[derive(Clone, Copy, clap::ValueEnum)]
enum Autostart {
    On,
    Off,
    Status,
}

#[derive(Parser)]
#[command(version)]
struct Args {
    /// Show a normal window instead of rendering behind the desktop icons, in the
    /// foreground for this run only (the `windowed` setting does it permanently).
    #[arg(long)]
    windowed: bool,
    /// Displays to render on for this run: all, focused, builtin, a display id or a name.
    #[arg(long)]
    display: Option<String>,
    /// Resolve a display selection now (e.g. "focused") and store it in the config file.
    #[arg(long, value_name = "DISPLAY")]
    set_display: Option<String>,
    /// List connected displays and exit.
    #[arg(long)]
    list_displays: bool,
    /// Tell the running daemon to move to the display you are typing on.
    #[arg(long, group = "control")]
    here: bool,
    /// Tell the running daemon to stop rendering (audio analysis keeps running).
    #[arg(long, group = "control")]
    hide: bool,
    /// Tell the running daemon to render again.
    #[arg(long, group = "control")]
    show: bool,
    /// Toggle rendering of the running daemon.
    #[arg(long, group = "control")]
    toggle: bool,
    /// Set the brightness of the running daemon in percent (5-100).
    #[arg(long, group = "control", value_name = "PERCENT")]
    brightness: Option<f32>,
    /// Show the lock-screen view for 5 seconds on the running daemon.
    #[arg(long, group = "control")]
    preview_lock: bool,
    /// Stop the running daemon.
    #[arg(long, group = "control")]
    quit: bool,
    /// Start phenidated at login (on), stop doing so (off), or print the current state.
    /// Points at this binary, so rerun it after moving the checkout.
    #[arg(long, value_name = "on|off|status")]
    autostart: Option<Autostart>,
    /// Audio source: system, firefox, or an app bundle id prefix (stored when changed in settings).
    #[arg(long)]
    source: Option<String>,
}

fn list_displays(mtm: MainThreadMarker) {
    let focused = displays::focused();
    for d in displays::list(mtm) {
        let mut tags = Vec::new();
        if d.builtin {
            tags.push("builtin");
        }
        if Some(d.id) == focused {
            tags.push("focused");
        }
        println!("{}  {:<28} {}", d.stable_id, d.name, tags.join(", "));
    }
}

fn set_display(mtm: MainThreadMarker, mut config: Settings, selection: &str) -> Result<()> {
    let all = displays::list(mtm);
    let keyword = matches!(selection.to_ascii_lowercase().as_str(), "all" | "builtin");
    config.display = if keyword {
        selection.to_ascii_lowercase()
    } else {
        let ids = displays::select(selection, &all);
        let Some(d) = ids.first().and_then(|id| all.iter().find(|d| d.id == *id)) else {
            bail!("{selection:?} matches no connected display (see --list-displays)");
        };
        println!("selected {} ({})", d.name, d.stable_id);
        d.stable_id.clone()
    };
    let path = config::save(&config)?;
    println!("saved display = {:?} to {}", config.display, path.display());
    Ok(())
}

fn control(args: &Args) -> Result<bool> {
    use phenidate_protocol::{read_msg, socket_path, write_msg};
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;

    if !(args.here || args.hide || args.show || args.toggle || args.quit || args.preview_lock)
        && args.brightness.is_none()
    {
        return Ok(false);
    }
    let stream =
        UnixStream::connect(socket_path()).context("phenidated is not running (start it first)")?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    if args.quit {
        write_msg(&mut writer, &Request::Quit)?;
        println!("phenidated stopped");
        return Ok(true);
    }
    if args.preview_lock {
        write_msg(&mut writer, &Request::PreviewLockScreen)?;
        println!("showing the lock screen view for 5 s");
        return Ok(true);
    }
    write_msg(&mut writer, &Request::GetState)?;
    let Some(Event::State { mut settings, .. }) = read_msg::<Event>(&mut reader)? else {
        bail!("unexpected reply from phenidated");
    };
    if args.here {
        settings.display = "focused".into();
    }
    if args.hide {
        settings.enabled = false;
    }
    if args.show {
        settings.enabled = true;
    }
    if args.toggle {
        settings.enabled = !settings.enabled;
    }
    if let Some(percent) = args.brightness {
        settings.brightness = percent / 100.0;
    }
    write_msg(&mut writer, &Request::Update { settings })?;
    loop {
        match read_msg::<Event>(&mut reader)? {
            Some(Event::Error { message }) => bail!("{message}"),
            Some(Event::State {
                settings, displays, ..
            }) => {
                let name = displays
                    .iter()
                    .find(|d| d.stable_id == settings.display)
                    .map_or(settings.display.as_str(), |d| d.name.as_str());
                println!(
                    "display: {name}, rendering: {}, brightness: {:.0}%",
                    if settings.enabled { "on" } else { "off" },
                    settings.brightness * 100.0
                );
                return Ok(true);
            }
            Some(_) => {}
            None => bail!("phenidated closed the connection"),
        }
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();
    if let Some(autostart) = args.autostart {
        if !matches!(autostart, Autostart::Status) {
            login::set(matches!(autostart, Autostart::On))?;
        }
        println!("autostart: {}", if login::enabled() { "on" } else { "off" });
        return Ok(());
    }
    if control(&args)? {
        return Ok(());
    }
    let mtm = MainThreadMarker::new().context("main must run on the main thread")?;
    let mut config = config::load()?;

    if args.list_displays {
        list_displays(mtm);
        return Ok(());
    }
    if let Some(selection) = &args.set_display {
        return set_display(mtm, config, selection);
    }

    if let Some(source) = args.source {
        config.source = source;
    }

    let windowed = args.windowed || config.windowed;
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .with_activation_policy(if windowed {
            ActivationPolicy::Regular
        } else {
            ActivationPolicy::Accessory
        })
        .build()?;
    let shared = Shared::new();
    let proxy = event_loop.create_proxy();
    server::start(proxy.clone(), shared.clone())?;
    let lock_proxy = proxy.clone();
    skylight::spawn_lock_watcher(move |locked| {
        let _ = lock_proxy.send_event(UserEvent::Locked(locked));
    })?;
    let audio_access = permission::status();
    let tick_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("tick".into())
        .spawn(move || {
            // Checked here because each check is a synchronous call to tccd, and it
            // catches access switched on in System Settings.
            let mut access = audio_access;
            while tick_proxy.send_event(UserEvent::Tick).is_ok() {
                let now = permission::status();
                if now != access {
                    access = now;
                    let _ = tick_proxy.send_event(UserEvent::AudioAccess(now));
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        })?;
    let mut app = App {
        gpu: None,
        renderer: None,
        outputs: Vec::new(),
        shared,
        engine: None,
        settings: config,
        source_label: String::new(),
        desktop_level: !windowed,
        cli_windowed: args.windowed,
        audio_access,
        display_override: args.display,
        proxy,
        tray: None,
        lock_space: None,
        locked: false,
        preview: None,
        preview_seq: 0,
        quiet_since: None,
        playhead: playhead::Playhead::default(),
        idle: false,
        tray_login: false,
        stats: RenderStats::default(),
        display_layout: Vec::new(),
        pending_layout: None,
        engine_started: Instant::now(),
    };
    log::info!("system audio access: {:?}", app.audio_access);
    if app.audio_access == AudioAccess::Unknown
        && let Err(e) = app.ask_audio_access()
    {
        log::warn!("requesting system audio access failed: {e:#}");
    }
    app.start_engine();
    event_loop.run_app(&mut app)?;
    let _ = std::fs::remove_file(phenidate_protocol::socket_path());
    Ok(())
}
