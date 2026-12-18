use std::io::BufReader;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use phenidate_analysis::Instrument;
use phenidate_protocol::{Event, InstrumentTelemetry, Request, Telemetry, read_msg, write_msg};
use winit::event_loop::EventLoopProxy;

use crate::engine::Shared;

pub enum UserEvent {
    /// A client request, answered on the main thread through `reply`.
    Request(Request, mpsc::Sender<Event>),
    /// A menu bar menu item was clicked.
    Menu(tray_icon::menu::MenuId),
    /// The session was locked (true) or unlocked (false).
    Locked(bool),
    /// The lock-screen preview started by this generation has run its time.
    PreviewEnd(u64),
    /// System audio access changed, or its prompt was answered.
    AudioAccess(phenidate_protocol::AudioAccess),
    /// Once per second: check displays and audio capture health.
    Tick,
}

const TELEMETRY_INTERVAL: Duration = Duration::from_millis(33);

pub fn start(proxy: EventLoopProxy<UserEvent>, shared: Arc<Mutex<Shared>>) -> Result<()> {
    let path = phenidate_protocol::socket_path();
    if UnixStream::connect(&path).is_ok() {
        bail!(
            "another phenidated is already listening on {}",
            path.display()
        );
    }
    if let Some(dir) = path.parent() {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
    log::info!("listening on {}", path.display());
    std::thread::Builder::new()
        .name("ipc-accept".into())
        .spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let (proxy, shared) = (proxy.clone(), shared.clone());
                        let _ = std::thread::Builder::new().name("ipc-client".into()).spawn(
                            move || {
                                if let Err(e) = serve(stream, proxy, shared) {
                                    log::debug!("client disconnected: {e:#}");
                                }
                            },
                        );
                    }
                    Err(e) => log::warn!("accept failed: {e}"),
                }
            }
        })?;
    Ok(())
}

fn serve(
    stream: UnixStream,
    proxy: EventLoopProxy<UserEvent>,
    shared: Arc<Mutex<Shared>>,
) -> Result<()> {
    let (tx, rx) = mpsc::channel::<Event>();
    let mut writer = stream.try_clone()?;
    // One writer per client keeps replies and telemetry from interleaving mid-line.
    std::thread::Builder::new()
        .name("ipc-writer".into())
        .spawn(move || {
            for event in rx {
                if write_msg(&mut writer, &event).is_err() {
                    break;
                }
            }
        })?;

    let mut reader = BufReader::new(stream);
    let mut subscribed = false;
    while let Some(request) = read_msg::<Request>(&mut reader)? {
        if matches!(request, Request::Subscribe) {
            if !subscribed {
                subscribed = true;
                spawn_telemetry(tx.clone(), shared.clone())?;
            }
            continue;
        }
        if proxy
            .send_event(UserEvent::Request(request, tx.clone()))
            .is_err()
        {
            break;
        }
    }
    Ok(())
}

fn spawn_telemetry(tx: mpsc::Sender<Event>, shared: Arc<Mutex<Shared>>) -> Result<()> {
    std::thread::Builder::new()
        .name("ipc-telemetry".into())
        .spawn(move || {
            loop {
                let telemetry = {
                    let shared = shared.lock().expect("analysis state poisoned");
                    shared.history.latest().map(|f| Telemetry {
                        time: f.time,
                        bpm: f.tempo.bpm,
                        confidence: f.tempo.confidence,
                        beat_phase: f.beat.phase,
                        bar_phase: f.beat.bar_phase,
                        key: f.key.map(|k| k.name()),
                        lufs_momentary: f.loudness_momentary,
                        lufs_short: f.loudness_short,
                        instruments: Instrument::ALL
                            .iter()
                            .map(|&i| {
                                let st = f.instruments[i as usize];
                                InstrumentTelemetry {
                                    label: i.label().to_string(),
                                    level: st.level,
                                    peak: st.peak,
                                    onset: st.onset,
                                }
                            })
                            .collect(),
                    })
                };
                if let Some(t) = telemetry
                    && tx.send(Event::Telemetry(t)).is_err()
                {
                    break;
                }
                std::thread::sleep(TELEMETRY_INTERVAL);
            }
        })?;
    Ok(())
}
