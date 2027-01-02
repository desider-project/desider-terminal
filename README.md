# desider-terminal

A terminal emulator for the Desider desktop, built with GTK4 and `libdesider`.

## Features

- PTY-backed shell with ANSI 256-colour / truecolour rendering
- CJK wide-character support and scrollback with smooth scrolling
- Multi-tab support (`Ctrl+Shift+T`, `Ctrl+Shift+W`, `Ctrl+PageUp` / `Ctrl+PageDown`)
- Frosted window card with a floating topbar
- Configurable font family and size via `~/.config/desider/desider-terminal.conf`
- URL hover and `Ctrl+Click` to open links

## Build

Requires Rust, GTK 4 and the installed `libdesider` package, which
provides its Rust source at `/usr/src/desider/libdesider`:

```bash
cargo build --release
```

Run:

```bash
cargo run --release
```

To build the Arch package from this repository (requires the installed
`libdesider` package):

```bash
cd packaging/arch && makepkg -f
```

## Configuration

`~/.config/desider/desider-terminal.conf` is created on first run:

```ini
font = Monospace
font_size = 12
```

## License

desider-terminal is licensed under GPL-3.0-or-later. See [LICENSE](LICENSE).
