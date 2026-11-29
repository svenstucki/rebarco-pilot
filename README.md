# ReBarco MIDI

Rust firmware for the ESP32-C6 controller of the (Bastli) Barco LED strips.
The goal is to drive the strip from a BLE MIDI keyboard
(see [KEYBOARD_IFACE.md](KEYBOARD_IFACE.md)). For now the firmware plays sample
animations.

- [HARDWARE.md](HARDWARE.md): pin map, RS485 link and frame format, open questions.
- [firmware/](firmware/): the firmware (bare-metal `esp-hal` + Embassy, no ESP-IDF).

## Animations

The rotary switch selects the animation at boot. The button (GPIO9) cycles
through them. The status LED shows which one is running.

| Switch | Animation | Status LED |
|---|---|---|
| 0, 5, A, F | Gradient (same as the old test pattern) | white |
| 1, 6, B | Rainbow | green |
| 2, 7, C | Comet | blue |
| 3, 8, D | Breathe | magenta |
| 4, 9, E | Channel test: slow sine pulses, 1× red, 2× green, 3× blue, 4× white | yellow |

## Build and flash

One-time setup:

```bash
rustup target add riscv32imac-unknown-none-elf
```

```bash
cargo install probe-rs-tools --locked
```

Then connect the board over USB-C. probe-rs uses the C6's built-in USB JTAG,
so no extra hardware is needed. Flash it and watch the logs:

```bash
cd firmware && cargo run --release
```

Logs come over RTT via `defmt`. Change the log level with `DEFMT_LOG` in
`firmware/.cargo/config.toml`.
