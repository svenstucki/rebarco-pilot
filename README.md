# ReBarco Pilot

Rust firmware for the ESP32-C6 controller of the (Bastli) Barco LED strips,
controlled over BLE. It connects to a BLE MIDI keyboard (tested with the
M-VAVE SMK25II) and turns what you play into light, or serves a Web Bluetooth
control page ([web/index.html](web/index.html)). It also has a few stand-alone
demo animations.

It's a Rust rewrite of [dmugioiu/ReBarco](https://github.com/dmugioiu/ReBarco),
the original ESP-IDF firmware for these strips (controlled over Wi-Fi and
MQTT). The pin map and the strip protocol come from there.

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
| 3, 8, D | Breathe: a slow breath rolling along the strip | magenta |
| 4, 9, E | **Web**: control from the browser, see below | green: blinking while waiting, steady when connected |

### Web mode

The strip advertises as **ReBarco** and runs a GATT server (protocol in
[firmware/src/web.rs](firmware/src/web.rs)). Open
[web/index.html](web/index.html) in Chrome or Edge (desktop or Android;
Safari and iOS have no Web Bluetooth), straight from the file system, and
connect. Modes:

- **Off, Colour (steady or pulsing), Rainbow:** run on the strip itself and
  keep going when the page is closed.
- **Fire, Audio, Paint, Timer:** drawn by the page and streamed as raw
  pixels (~30–60 ms latency); they run while the page is open, also in a
  background tab.
  - Fire: flames burning outwards from 1–6 evenly spaced points.
  - Audio (microphone, or shared tab/system audio): a mirrored spectrum,
    1–10 frequency bands, or waves on every beat.
  - Paint: draw on the live view of the strip.
  - Timer: a bar shrinking to the middle, green to red, then a red pulse.

A collapsible Diagnostics section has the stream speed test, the negotiated
connection parameters and the log.

### MIDI mode on the strip

The strip is one straight row of 112 LEDs. Inside it is wired as four
28-LED segments (only visible from the back); the status display uses the
first two quarters, counted from the connector end.

- **Not connected:** only the first quarter is lit. Its first 3 LEDs hold the state
  colour, the rest animates: blue comet = scanning, amber closing bars =
  connecting, red fade = connection lost (then it scans again).
- **On connect (4 s):** the first quarter wipes green, and the second shows the keyboard's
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
