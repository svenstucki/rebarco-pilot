# ReBarco MIDI

Rust firmware for the ESP32-C6 controller of the (Bastli) Barco LED strips.
It connects to a BLE MIDI keyboard (tested with the M-VAVE SMK25II) and
turns what you play into light. It also has a few stand-alone demo animations.

- [HARDWARE.md](HARDWARE.md): pin map, RS485 link and frame format, the
  keyboard's BLE interface as measured, open questions.
- [firmware/src/show.rs](firmware/src/show.rs): what each keyboard control
  does on the strip.
- [firmware/](firmware/): the firmware (bare-metal `esp-hal` + Embassy, no ESP-IDF).

## Modes

The rotary switch selects the mode at boot. The button (GPIO9) cycles
MIDI → the five demos → MIDI. BLE stays connected in every mode.

| Switch | Mode | Status LED |
|---|---|---|
| 0 | **MIDI**: keyboard-driven light show | link state: blue scanning, amber connecting, green connected, red lost |
| 1, 6, B | Gradient (same as the old test pattern) | white |
| 2, 7, C | Rainbow | green |
| 3, 8, D | Comet | blue |
| 4, 9, E | Breathe | magenta |
| 5, A, F | Channel test: slow sine pulses, 1× red, 2× green, 3× blue, 4× white | yellow |

### MIDI mode on the strip

The strip is mounted as four arms of 28 LEDs (arm 1 at the connector).

- **Not connected:** only arm 1 is lit. Its first 3 LEDs hold the state
  colour, the rest animates: blue comet = scanning, amber closing bars =
  connecting, red fade = connection lost (then it scans again).
- **On connect (4 s):** arm 1 wipes green, and arm 2 shows the keyboard's
  battery level as a bar between two white end markers (red → green by level).
- **Connected:** the whole strip reacts to the keyboard until it disconnects.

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
