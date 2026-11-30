# ReBarco hardware notes

What we know about the Barco LED strip and its ESP32-C6 controller board, and
how sure we are of each point.

## Sources

There is no schematic or datasheet. Everything here comes from:

1. **The ReBarco C firmware** ([dmugioiu/ReBarco](https://github.com/dmugioiu/ReBarco),
   local checkout `../Rebarco`, commit `89fb362`, ESP-IDF 5.4). Its README calls
   the project a *"Revival of the Bastli Barco LED Strips"*. The repo contains
   only firmware: no KiCad files, photos or pinout.
2. **Probing the board over USB** (esptool and probe-rs).
3. **Running the Rust firmware** in this repo on the board.

Confidence labels used below:

- **Confirmed**: measured on the board, or observed while running.
- **From code**: what the C firmware does, which presumably worked on the real hardware.
- **Assumption**: inferred, not checked yet.

## Controller board

| Item | Value | Confidence |
|---|---|---|
| MCU | ESP32-C6, QFN40, silicon rev v0.1, single-core RISC-V, 160 MHz | Confirmed (esptool) |
| Radios | Wi-Fi 6, BLE 5, 802.15.4 | Confirmed (esptool) |
| Flash | 8 MB, GigaDevice GD25Q64 (JEDEC c8/4017), DIO 80 MHz | Size and ID confirmed. The C project's `sdkconfig` only claimed 2 MB. |
| PSRAM | none | Confirmed |
| Crystal | 40 MHz | Confirmed |
| USB | ESP32-C6 native USB-Serial/JTAG (`303a:1001`) shows up as `/dev/cu.usbmodem*` and as an `EspJtag` probe in probe-rs | Confirmed |

## Pin map

| GPIO | Function | Direction | Notes | Confidence |
|---|---|---|---|---|
| 0 | Rotary switch bit 0 | in | Active-low, no internal pull | From code |
| 1 | Rotary switch bit 1 | in | Active-low, no internal pull | From code |
| 2 | Rotary switch bit 2 | in | Active-low, no internal pull | From code |
| 3 | Rotary switch bit 3 | in | Active-low, no internal pull | From code |
| 9 | User button (also the BOOT strapping pin) | in | Falling-edge interrupt in C. Hold it during reset for download mode. | From code |
| 18 | RS485 TX (UART1 TXD) to transceiver DI | out | 500 kbaud 8N1 | From code |
| 19 | RS485 RX (UART1 RXD) from transceiver RO | in | Configured in C, but nothing ever reads it | From code |
| 20 | RS485 DE (and probably /RE), driven as UART1 RTS | out | Transmit enable | From code |
| 21 | Status LED blue | out (PWM) | Active-low | From code |
| 22 | Status LED green | out (PWM) | Active-low | From code |
| 23 | Status LED red | out (PWM) | Active-low | From code |
| 12, 13 | USB D-/D+ | — | Used for flashing, logs and JTAG. Don't reuse. | Confirmed |

The rotary switch reads `0x0` on this unit (confirmed). With no internal pulls,
the board must have external pull-ups, with the switch pulling to GND
(**assumption**, consistent with the C code inverting the levels).

## Status LED

- An RGB LED on three LEDC PWM channels. The C firmware ran it at 4 kHz with
  13-bit resolution.
- **Active-low**: the C code treats full duty (8192 of 8192) as *off*, and its
  `RGB_TO_DUTY(x)` is `8192 - x * 8192 / 255`. That points to a common-anode
  LED driven directly from the pins.
- The C firmware used it to show state: green = test pattern, orange =
  connecting, blue = MQTT broker found, dim green = idle, red blinking = error.

## LED strip link (RS485)

| Item | Value | Confidence |
|---|---|---|
| Physical layer | RS485 through a transceiver on the controller board | From code |
| UART | UART1, 500 000 baud, 8 data bits, no parity, 1 stop bit, no flow control | From code |
| Direction | One-way, controller to strip. Nothing is ever read back. | From code |
| Direction control | C used `UART_MODE_RS485_COLLISION_DETECT` with RTS on GPIO20. The Rust firmware simply holds GPIO20 high (transmit enabled) the whole time. | Confirmed working: holding GPIO20 high drives the strip. Whether /RE is tied to DE is still unknown. |
| Transceiver part | unknown | — |
| Connector / cable pinout | unknown | — |
| Strip power | 50 W supply, plenty for full white | Confirmed |

### Frame format

```
+------+------+------+------+---------------------------------------+
| 0x0F | 0xF1 | 0x03 | 0xF2 | 112 × (R, G, B), one byte each         |
+------+------+------+------+---------------------------------------+
  sync pattern (4 bytes)       payload 336 bytes
```

- **340 bytes** per frame, about **6.8 ms** on the wire at 500 kbaud
  (10 bits per byte). The link could carry up to ~147 frames/s.
- **112 pixels** per strip, 3 channels each, 8 bits per channel (from code).
- **Channel order R, G, B** (confirmed).
- **Value range**: the C test pattern only went up to `2 × 111 = 222`, and the
  MQTT mode used the full 0–255. The Rust firmware uses the full 0–255
  (confirmed working).
- **Pixel 0** is the first triplet after the sync pattern. It is at the
  **connector end** of the strip (confirmed with a gradient test pattern).
- **Geometry**: one straight row of 112 evenly spaced LEDs, pixel order =
  physical order. Inside, it's built from four 28-LED segments; the gaps
  between them are only visible from the back (confirmed).
- **Low end cut-off**: with a gradient test pattern at half brightness, the first
  ~8 pixels (values 0–7) look black. So the strip shows nothing visible below
  roughly 8/255, which suggests linear PWM with no gamma in the strip
  (confirmed by eye, threshold approximate).
- **Refresh**: the C firmware sent the test pattern every 500 ms, and in MQTT
  mode only when the colour changed. So the strip latches and holds a frame;
  it doesn't need a continuous stream (from code). The Rust firmware sends at
  50 fps, and in Web mode whenever a streamed frame arrives (about 70 fps
  works, confirmed).
- **Addressing**: there's no address byte, so every strip on the bus shows the
  same frame. The C README mentions an older Bastli UDP protocol that may have
  used several strips, and suggests using the rotary switch as an address. How
  multiple strips were addressed originally is unknown.

## Keyboard: M-VAVE SMK25II over BLE

Measured with this firmware.

| Item | Value |
|---|---|
| GATT Device Name | `SMK25II` (not in the advertisement; found via the BLE-MIDI service UUID) |
| Pairing / bonding | not needed for MIDI notifications |
| Battery | standard Battery service (level readable); shown on the strip on connect |

GATT table:

| Service | Characteristics |
|---|---|
| `0x1800` GAP | `2A00` name, `2A01` appearance, `2A04` connection parameters |
| `0x1801` GATT | `2A05` service changed |
| `0x180A` Device Information | `2A29` manufacturer, `2A24` model number |
| `0x180F` Battery | `2A19` level (read, notify) |
| `0xAE40` vendor | `AE41` write without response, `AE42` notify |
| `0xAE00` vendor | `AE01` write without response, `AE02` notify |
| BLE-MIDI `03B80E5A-…` | MIDI I/O `7772E5DB-…` (read, write without response, notify) |

`AE41` matches the configuration channel described for the SMK25 in
[PatttF/SMK](https://github.com/PatttF/SMK), where the BLE name is `SMK25V2`.

MIDI it sends over BLE with its current preset:

| Control | Message |
|---|---|
| Keys | Note on/off, channel 1 (48–72 seen). Velocity: median ~68, 90 % ≤ 99, max 125 |
| Pads | Note on/off, channel 10. Two 2×4 blocks, bottom row first: left 36–39 (bottom) / 40–43 (top), right 44–47 / 48–51. Exception: the bottom-right pad sends 43, the same as top pad 4 (set by the keyboard preset) |
| Pad pressure | Channel aftertouch, channel 10 |
| Mod wheel | CC1, channel 1 |
| Pitch bend | Pitch bend, channel 1 |
| Knobs | Control change, channel 1, absolute 0–127. CC30, CC36 and CC37 seen so far |
| Play/Stop/Rec, preset buttons | nothing |

Pad LEDs (turquoise top row, purple bottom row by default) do **not** react
to incoming MIDI notes: note on/off on channel 10 (velocity 127 and 20) and on
channel 1 changed nothing. Per PatttF/SMK, pad colours are stored in the
preset and only change via flash writes on `AE41`.

## Boot and flash layout

- The C firmware used the IDF `partitions_singleapp_large.csv` layout
  (partition table at `0x8000`).
- The Rust firmware is flashed by probe-rs, which writes its own ESP-IDF
  second-stage bootloader and partition table plus the app.
- A full 8 MB dump of the original C firmware, taken before the first Rust
  flash, is in `backup/flash-before-rust-8MB.bin` (gitignored). To restore it:

  ```bash
  esptool --port /dev/cu.usbmodem* write-flash 0 backup/flash-before-rust-8MB.bin
  ```

## Observed quirks

- esp-hal logs `RcFastDivClk calibration failed` at boot on this rev v0.1
  chip. It affects the RC fast clock calibration only, not the UART or LEDC,
  which run off the 40 MHz crystal / PLL.

## Open questions / to verify on the bench

1. Is /RE tied to DE? (DE active-high is confirmed.) Check with a scope on
   GPIO20 and the A/B lines.
2. Is the line terminated and biased on the controller board?
3. Connector pinout between controller and strip.
4. Maximum frame rate the strip accepts (about 70 fps is fine), and whether
   it needs an idle gap between frames.
5. How multiple strips were addressed (if at all) in the original Bastli setup.
