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
MIDI → the three demos → Web → MIDI. In MIDI and the demos the keyboard
stays connected; Web mode drops it and waits for the browser instead.

| Switch | Mode | Status LED |
|---|---|---|
| 0, 5, A, F | **MIDI**: keyboard-driven light show | link state: blue scanning, amber connecting, green connected, red lost |
| 1, 6, B | Rainbow | green |
| 2, 7, C | Comet: three comets bouncing at different speeds, with flickering embers | blue |
| 3, 8, D | Breathe: the arms breathe in turn, so the light rolls from arm 1 to arm 4 | magenta |
| 4, 9, E | **Web**: control from the browser, see below | green: blinking while waiting, steady when connected |

### Web mode

The strip advertises as **ReBarco** and runs a GATT server (protocol in
[firmware/src/web.rs](firmware/src/web.rs)). Open
[web/index.html](web/index.html) in Chrome or Edge (desktop or Android;
Safari and iOS have no Web Bluetooth). It has to be served from `localhost`
or `https`:

```bash
cd web && python3 -m http.server 8000
```

Then open http://localhost:8000. The page picks a scene (off, solid,
pulse, rainbow) with colour, brightness and speed, and has
a speed test that streams raw frames at a chosen rate and shows how many
reach the strip.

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
