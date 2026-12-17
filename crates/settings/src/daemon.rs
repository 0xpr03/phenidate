use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::Duration;

use gpui::{App, BorrowAppContext, Global};
use phenidate_protocol::{
    DisplayInfo, Event, Request, Settings, Telemetry, read_msg, socket_path, write_msg,
};

/// Mirror of the daemon's state, readable from setting field closures.
#[derive(Default)]
pub struct Daemon {
    pub settings: Settings,
    pub displays: Vec<DisplayInfo>,
    pub launch_at_login: bool,
    pub telemetry: Option<Telemetry>,
    pub connected: bool,
    pub error: Option<String>,
    requests: Option<mpsc::Sender<Request>>,
}

impl Global for Daemon {}

pub enum Incoming {
    Connected(mpsc::Sender<Request>),
    Disconnected,
    Event(Event),
}

impl Daemon {
    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// Applies `change` locally right away and sends the result to the daemon.
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
        cx.update_global::<Self, _>(|d, _| {
            change(&mut d.settings);
            if let Some(tx) = &d.requests {
                let _ = tx.send(Request::Update {
                    settings: d.settings.clone(),
                });
            }
        });
        cx.refresh_windows();
    }

    pub fn set_launch_at_login(cx: &mut App, enabled: bool) {
        cx.update_global::<Self, _>(|d, _| {
            d.launch_at_login = enabled;
            if let Some(tx) = &d.requests {
                let _ = tx.send(Request::SetLaunchAtLogin { enabled });
            }
        });
        cx.refresh_windows();
    }

    pub fn handle(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Connected(tx) => {
                self.connected = true;
                self.requests = Some(tx);
            }
            Incoming::Disconnected => {
                self.connected = false;
                self.requests = None;
                self.telemetry = None;
            }
            Incoming::Event(Event::State {
                settings,
                displays,
                launch_at_login,
            }) => {
                self.settings = settings;
                self.displays = displays;
                self.launch_at_login = launch_at_login;
                self.error = None;
            }
            Incoming::Event(Event::Telemetry(t)) => self.telemetry = Some(t),
            Incoming::Event(Event::Error { message }) => self.error = Some(message),
        }
    }
}

/// Keeps a connection to phenidated alive, reconnecting every second.
pub fn spawn_connection(out: mpsc::Sender<Incoming>) {
    std::thread::Builder::new()
        .name("daemon-conn".into())
        .spawn(move || {
            loop {
                if let Ok(stream) = UnixStream::connect(socket_path())
                    && run(stream, &out).is_err()
                    && out.send(Incoming::Disconnected).is_err()
                {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .expect("spawn connection thread");
}

fn run(stream: UnixStream, out: &mpsc::Sender<Incoming>) -> std::io::Result<()> {
    let (tx, rx) = mpsc::channel::<Request>();
    let mut writer = stream.try_clone()?;
    write_msg(&mut writer, &Request::GetState)?;
    write_msg(&mut writer, &Request::Subscribe)?;
    std::thread::spawn(move || {
        for request in rx {
            if write_msg(&mut writer, &request).is_err() {
                break;
            }
        }
    });
    if out.send(Incoming::Connected(tx)).is_err() {
        return Ok(());
    }
    let mut reader = BufReader::new(stream);
    while let Some(event) = read_msg::<Event>(&mut reader)? {
        if out.send(Incoming::Event(event)).is_err() {
            return Ok(());
        }
    }
    Err(std::io::ErrorKind::UnexpectedEof.into())
}
