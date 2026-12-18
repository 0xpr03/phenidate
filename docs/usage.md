# Usage

While running, phenidate has a menu bar icon (equaliser glyph plus the current BPM) with
show/hide, "move to the screen I'm using", "show in a window", display, brightness, audio
source and panel choices, "show on lock screen", settings, launch at login and quit.

## Audio access

phenidate needs "System Audio Recording Only" access. macOS asks once, on the first start;
without access the dashboard renders but only sees silence. The menu bar menu and the
Audio page of the settings show the current state: while undecided they can ask again,
after a denial they open System Settings → Privacy & Security → Screen & System Audio
Recording, where `phenidated` has a switch. If it is missing from that list, add the
binary with "+" (⌘⇧G and the output of `readlink -f $(which phenidated)`).

"Show on lock screen" is off by default: it uses private SkyLight APIs (as SkyLightWindow
and Sapphire do) to place a window above the lock screen, so anyone at the machine sees
the dashboard while it is locked.

| Command | What it does |
|---|---|
| `just start` | Start the wallpaper in the background (log: `~/Library/Logs/phenidate.log`) |
| `just stop` | Stop it |
| `just autostart on` / `off` / `status` | Start at login (a LaunchAgent pointing at this checkout's build; rerun after moving it) |
| `just here` | Move it to the display you are typing on (remembered) |
| `just hide` / `just show` / `just toggle` | Stop / resume rendering; analysis keeps running |
| `just dim 40` | Brightness in percent |
| `just settings` | Settings window (display, audio source, visual delay, panels, live view) |
| `just window` | Run in a normal window on the built-in display in the foreground, for testing (the "Show as" setting makes the window permanent) |
| `just displays` | List displays with their stable ids |
| `just logs` | Follow the log |
| `just` | List all commands |

The same controls are flags on the binary: `phenidated --here | --hide | --show | --toggle
| --brightness N | --quit | --autostart on|off|status`. They talk to the running daemon over a per-user socket, so
they can be bound to global hotkeys with any launcher (Raycast, skhd, Shortcuts).

Settings live in `~/.config/phenidate/config.toml`.

## Code layout

- `crates/capture` — Core Audio process tap
- `crates/analysis` — spectrum, instruments, onsets, tempo, beats, key, loudness
- `crates/render` — wgpu dashboard renderer
- `crates/phenidated` — the daemon: desktop windows, IPC, settings
- `crates/settings` — gpui settings app
- `crates/protocol` — daemon/client messages

