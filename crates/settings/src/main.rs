mod daemon;

use std::sync::mpsc;
use std::time::Duration;

use gpui::{
    App, BorrowAppContext, Bounds, Context, SharedString, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, rgb, size,
};
use gpui_component::button::Button;
use gpui_component::setting::{
    NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_component::{Theme, ThemeMode};
use phenidate_protocol::{AudioAccess, Panels, Request};

use daemon::{Daemon, Incoming};

struct SettingsWindow;

fn instrument_color(label: &str) -> u32 {
    match label {
        "SUB" => 0x8b5cf6,
        "KICK" => 0xef4444,
        "BASS" => 0xf97316,
        "SNARE" => 0xfacc15,
        "VOCALS" => 0x4ade80,
        "PRESENCE" => 0x2dd4bf,
        "HI-HAT" => 0x38bdf8,
        _ => 0xc084fc,
    }
}

fn live_view(cx: &App) -> impl IntoElement + use<> {
    let d = Daemon::get(cx);
    let status = if d.connected {
        "connected to phenidated".to_string()
    } else {
        "phenidated is not running".to_string()
    };
    let t = d.telemetry.clone();
    let bpm = t
        .as_ref()
        .filter(|t| t.bpm > 0.0)
        .map_or("---".to_string(), |t| format!("{:.1}", t.bpm));
    let key = t
        .as_ref()
        .and_then(|t| t.key.clone())
        .unwrap_or_else(|| "--".into());
    let lufs = t
        .as_ref()
        .map_or("--".to_string(), |t| format!("{:.1}", t.lufs_short));
    let stat = |value: String, label: &'static str| {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_2xl().child(value))
            .child(div().text_xs().text_color(rgb(0x8a90a6)).child(label))
    };
    let meters = t
        .map(|t| t.instruments)
        .unwrap_or_default()
        .into_iter()
        .map(|i| {
            let color = instrument_color(&i.label);
            let level = i.level.clamp(0.0, 1.0);
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .w(px(18.))
                        .h(px(90.))
                        .rounded_sm()
                        .bg(rgb(0x1a1e2a))
                        .flex()
                        .flex_col()
                        .justify_end()
                        .child(
                            div()
                                .w_full()
                                .h(px(90. * level))
                                .rounded_sm()
                                .bg(rgb(color)),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x8a90a6))
                        .child(SharedString::from(i.label)),
                )
        });
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(div().text_sm().text_color(rgb(0x8a90a6)).child(status))
        .child(
            div()
                .flex()
                .gap_8()
                .child(stat(bpm, "BPM"))
                .child(stat(key, "KEY"))
                .child(stat(lufs, "LUFS (short)")),
        )
        .child(div().flex().gap_3().children(meters))
}

fn display_options(cx: &App) -> Vec<(SharedString, SharedString)> {
    let d = Daemon::get(cx);
    let mut options: Vec<(SharedString, SharedString)> = vec![
        ("all".into(), "All displays".into()),
        ("builtin".into(), "Built-in display".into()),
    ];
    for display in &d.displays {
        options.push((
            display.stable_id.clone().into(),
            display.name.clone().into(),
        ));
    }
    let current = d.settings.display.clone();
    if !options.iter().any(|(v, _)| v.as_ref() == current) {
        options.push((current.clone().into(), current.into()));
    }
    options
}

fn audio_access_view(cx: &App) -> impl IntoElement + use<> {
    let access = Daemon::get(cx).audio_access;
    let (text, color) = match access {
        AudioAccess::Granted => ("Allowed", 0x86efac),
        AudioAccess::Denied => ("Denied: the visualizer only sees silence", 0xfca5a5),
        AudioAccess::Unknown => ("Not decided yet", 0xfde68a),
    };
    let button = if access == AudioAccess::Unknown {
        Button::new("request-audio-access")
            .label("Ask for access")
            .on_click(|_, _, cx| Daemon::send(cx, Request::RequestAudioAccess))
    } else {
        Button::new("open-audio-settings")
            .label("Open System Settings")
            .on_click(|_, _, cx| Daemon::send(cx, Request::OpenAudioSettings))
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(div().text_color(rgb(color)).child(text))
        .child(button)
}

fn panel_switch(
    title: &'static str,
    get: fn(&Panels) -> bool,
    set: fn(&mut Panels, bool),
) -> SettingItem {
    SettingItem::new(
        title,
        SettingField::switch(
            move |cx| get(&Daemon::get(cx).settings.panels),
            move |v, cx| Daemon::update(cx, |s| set(&mut s.panels, v)),
        ),
    )
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pages = vec![
            SettingPage::new("Live").default_open(true).group(
                SettingGroup::new()
                    .title("Now playing")
                    .item(SettingItem::render(|_, _, cx| live_view(cx))),
            ),
            SettingPage::new("Display").group(
                SettingGroup::new()
                    .title("Where to render")
                    .item(
                        SettingItem::new(
                            "Show as",
                            SettingField::dropdown(
                                vec![
                                    ("background".into(), "Desktop background".into()),
                                    ("window".into(), "Window".into()),
                                ],
                                |cx| {
                                    if Daemon::get(cx).settings.windowed {
                                        "window".into()
                                    } else {
                                        "background".into()
                                    }
                                },
                                |v, cx| Daemon::update(cx, |s| s.windowed = v == "window"),
                            ),
                        )
                        .description(
                            "A window can be moved, resized and put in full screen. Closing it \
                             hides the visualizer; the menu bar icon brings it back.",
                        ),
                    )
                    .item(
                        SettingItem::new(
                            "Display",
                            SettingField::dropdown(
                                display_options(cx),
                                |cx| Daemon::get(cx).settings.display.clone().into(),
                                |v, cx| Daemon::update(cx, |s| s.display = v.to_string()),
                            ),
                        )
                        .description("Which screen shows the visualizer."),
                    )
                    .item(
                        SettingItem::new(
                            "This display",
                            SettingField::render(|_, _, _| {
                                Button::new("use-this-display")
                                    .label("Use the display this window is on")
                                    .on_click(|_, _, cx| {
                                        Daemon::update(cx, |s| s.display = "focused".into())
                                    })
                            }),
                        )
                        .description("Move this window to a screen, then click."),
                    ),
            ),
            SettingPage::new("Audio").group(
                SettingGroup::new()
                    .title("Input")
                    .item(
                        SettingItem::new(
                            "System audio access",
                            SettingField::render(|_, _, cx| audio_access_view(cx)),
                        )
                        .description(
                            "macOS lists it under Privacy & Security → Screen & System Audio \
                             Recording → System Audio Recording Only, as phenidated. macOS \
                             asks only once; after that, switch it there.",
                        ),
                    )
                    .item(
                        SettingItem::new(
                            "Source",
                            SettingField::dropdown(
                                vec![
                                    ("system".into(), "Everything the Mac plays".into()),
                                    ("firefox".into(), "Firefox only".into()),
                                ],
                                |cx| Daemon::get(cx).settings.source.clone().into(),
                                |v, cx| Daemon::update(cx, |s| s.source = v.to_string()),
                            ),
                        )
                        .description("Audio is captured locally through a Core Audio tap."),
                    )
                    .item(
                        SettingItem::new(
                            "Visual delay (ms)",
                            SettingField::number_input(
                                NumberFieldOptions {
                                    min: 0.0,
                                    max: 500.0,
                                    step: 10.0,
                                },
                                |cx| Daemon::get(cx).settings.latency_ms as f64,
                                |v, cx| Daemon::update(cx, |s| s.latency_ms = v as f32),
                            ),
                        )
                        .description(
                            "Delay the visuals to match delayed output, e.g. ~200 ms for Bluetooth.",
                        ),
                    ),
            ),
            SettingPage::new("Appearance").group(
                SettingGroup::new()
                    .title("Rendering")
                    .item(SettingItem::new(
                        "Enabled",
                        SettingField::switch(
                            |cx| Daemon::get(cx).settings.enabled,
                            |v, cx| Daemon::update(cx, |s| s.enabled = v),
                        ),
                    ))
                    .item(
                        SettingItem::new(
                            "Launch at login",
                            SettingField::switch(
                                |cx| Daemon::get(cx).launch_at_login,
                                |v, cx| Daemon::set_launch_at_login(cx, v),
                            ),
                        )
                        .description("Starts phenidate in the background when you log in."),
                    )
                    .item(
                        SettingItem::new(
                            "Show on lock screen",
                            SettingField::switch(
                                |cx| Daemon::get(cx).settings.lock_screen,
                                |v, cx| Daemon::update(cx, |s| s.lock_screen = v),
                            ),
                        )
                        .description(
                            "Keeps the dashboard visible while the Mac is locked. Anyone at the \
                             machine can see it. Uses private macOS APIs.",
                        ),
                    )
                    .item(
                        SettingItem::new(
                            "Frame rate cap",
                            SettingField::number_input(
                                NumberFieldOptions {
                                    min: 15.0,
                                    max: 240.0,
                                    step: 15.0,
                                },
                                |cx| Daemon::get(cx).settings.max_fps as f64,
                                |v, cx| Daemon::update(cx, |s| s.max_fps = v as u32),
                            ),
                        )
                        .description(
                            "Rounded down to an even share of the display's refresh rate \
                             (60 on a 100 Hz display gives 50). Rendering pauses while the \
                             desktop is covered and once the timeline has scrolled empty \
                             during silence.",
                        ),
                    )
                    .item(SettingItem::new(
                        "Brightness (%)",
                        SettingField::number_input(
                            NumberFieldOptions {
                                min: 5.0,
                                max: 100.0,
                                step: 5.0,
                            },
                            |cx| (Daemon::get(cx).settings.brightness * 100.0).round() as f64,
                            |v, cx| Daemon::update(cx, |s| s.brightness = v as f32 / 100.0),
                        ),
                    )),
            ),
            SettingPage::new("Panels").group(
                SettingGroup::new()
                    .title("Visible panels")
                    .item(panel_switch("Spectrum", |p| p.spectrum, |p, v| p.spectrum = v))
                    .item(panel_switch(
                        "Instruments",
                        |p| p.instruments,
                        |p, v| p.instruments = v,
                    ))
                    .item(panel_switch("Timeline", |p| p.timeline, |p, v| p.timeline = v))
                    .item(panel_switch("Trends", |p| p.trends, |p, v| p.trends = v)),
            ),
        ];
        let error = Daemon::get(cx).error.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .when_some(error, |this, e| {
                this.child(
                    div()
                        .px_4()
                        .py_2()
                        .bg(rgb(0x3b1219))
                        .text_color(rgb(0xfca5a5))
                        .child(e),
                )
            })
            .child(Settings::new("phenidate-settings").pages(pages))
    }
}

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        cx.set_global(Daemon::default());

        let (tx, rx) = mpsc::channel::<Incoming>();
        daemon::spawn_connection(tx);
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let mut changed = false;
                cx.update(|cx| {
                    cx.update_global::<Daemon, _>(|d, _| {
                        while let Ok(msg) = rx.try_recv() {
                            d.handle(msg);
                            changed = true;
                        }
                    });
                    if changed {
                        cx.refresh_windows();
                    }
                });
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(860.), px(600.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| SettingsWindow),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
