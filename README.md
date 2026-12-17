# phenidate

A music-analytics dashboard (spectrum, instruments, BPM and beats, key, loudness) that runs
as your desktop background and reacts to whatever your Mac is playing.

![phenidate dashboard](docs/screenshot.png)

Supported: macOS 14.2+ on Apple Silicon.

## Run

Requires [Nix](https://nixos.org/download) with flakes enabled.

```sh
nix develop         # or: direnv allow
just start          # first start asks for permission to record system audio
just stop
just autostart on   # start at login
just                # list all commands
```

Or without cloning: `nix run github:0xpr03/phenidate`.

More details: [docs/usage.md](docs/usage.md).

## License

[Apache-2.0](LICENSE)
