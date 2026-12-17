# Run inside `nix develop` or direnv (or prefix with `nix develop -c`).

bin := "target/release/phenidated"
log := env_var("HOME") / "Library/Logs/phenidate.log"

# List all commands (default).
help:
    @just --list --unsorted

# Build release binaries.
build:
    cargo build --release -p phenidated -p phenidate-settings

# Start the wallpaper in the background (logs to ~/Library/Logs/phenidate.log).
start: build
    nohup {{bin}} >> {{log}} 2>&1 &
    @echo "phenidated started, log: {{log}}"

# Stop the running wallpaper.
stop:
    {{bin}} --quit

# Start at login: `just autostart on`, `off` or `status`. Uses this checkout's build.
autostart state="status": build
    {{bin}} --autostart {{state}}

# Move the wallpaper to the display you are typing on (remembered).
here:
    {{bin}} --here

# Stop rendering; audio analysis keeps running.
hide:
    {{bin}} --hide

# Resume rendering.
show:
    {{bin}} --show

# Toggle rendering on and off.
toggle:
    {{bin}} --toggle

# Brightness in percent, e.g. `just dim 40`.
dim percent="40":
    {{bin}} --brightness {{percent}}

# Open the settings window.
settings: build
    nohup target/release/phenidate-settings >> {{log}} 2>&1 &

# Run in a normal window on the built-in display, in the foreground (Ctrl+C to stop).
window: build
    {{bin}} --windowed --display builtin

# List connected displays with their ids.
displays:
    {{bin}} --list-displays

# Follow the log.
logs:
    tail -f {{log}}

# Run the tests.
test:
    cargo test --workspace --release

# Check formatting and lints.
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
