# M-VAVE SMK-25 II – BLE Interface Integration

## Overview

The M-VAVE SMK-25 II is a Bluetooth 5.0 MIDI controller. A custom application can communicate with the device through two potentially independent interfaces:

- **Standard BLE MIDI:** Receiving and transmitting MIDI events.
- **Proprietary GATT interface:** Device configuration, preset management and RGB pad configuration.

The standard BLE MIDI interface is expected to be supported. The proprietary interface has been reverse-engineered for the related SMK25V2 model, but compatibility with the SMK-25 II is not confirmed.

## 1. Standard BLE MIDI Interface

### GATT UUIDs

| Attribute | UUID |
|---|---|
| MIDI Service | `03B80E5A-EDE8-4B33-A751-6CE34EC4C700` |
| MIDI I/O Characteristic | `7772E5DB-3868-4112-A1A9-F2669D106BF3` |

Characteristic operations:

- Read
- Notify
- Write Without Response

### Communication

The application acts as a BLE central, and the controller acts as a BLE peripheral.

The application subscribes to notifications on the MIDI I/O characteristic to receive MIDI events and writes to the same characteristic to transmit MIDI messages.

BLE MIDI uses standard MIDI 1.0 messages encapsulated in timestamped BLE packets.

### MIDI Messages

| Event | MIDI message | Status byte |
|---|---|---|
| Key/pad pressed | Note On | `0x90–0x9F` |
| Key/pad released | Note Off | `0x80–0x8F` |
| Rotary encoder | Control Change | `0xB0–0xBF` |
| Pitch bend | Pitch Bend | `0xE0–0xEF` |
| Modulation | Control Change | `0xB0–0xBF` |
| Transport controls | Configurable | Mapping-dependent |

The exact note numbers, CC identifiers and MIDI channels depend on the device configuration.

The implementation should also handle:

- Note On with zero velocity as Note Off.
- Multiple MIDI messages within a BLE packet.
- MIDI running status.
- BLE MIDI timestamps and rollover.
- Configurable MIDI channel and control mappings.
- Relative and absolute encoder values, depending on configuration.

Reference: [Official BLE MIDI Specification](https://midi.org/midi-over-bluetooth-low-energy-ble-midi)

## 2. Proprietary Configuration Interface

The proprietary configuration protocol was reverse-engineered from the manufacturer's MidiSuite application for the SMK25V2.

### Protocol Parameters

| Parameter | Value |
|---|---|
| Advertised device name | `SMK25V2` |
| Configuration characteristic | `0000ae41-0000-1000-8000-00805f9b34fb` |
| Transport | Direct GATT writes |
| Encoding | Raw binary |
| Inter-packet delay | 20 ms |
| Manufacturer prefix | `00 59` |
| Write command | `0x22` |
| Read command | `0x23` |

### Supported Functionality

The reverse-engineered protocol provides functionality for:

- MIDI channel configuration.
- Keyboard and drum pad note mapping.
- Rotary encoder configuration.
- Transport button configuration.
- Individual RGB pad colour configuration.
- Preset configuration and switching.

The underlying configuration protocol is largely shared between USB and BLE, with transport-specific encoding.

### Limitations

- Compatibility with the SMK-25 II is not confirmed.
- SMK25V2 and SMK-25 II are distinct product models.
- RGB colour configuration may involve persistent flash writes.
- Frequent RGB updates should therefore be avoided until the persistence behaviour is understood.
- Real-time LED feedback through standard MIDI messages is not confirmed.

Reference: [SMK – Reverse-Engineered Protocol and Driver](https://github.com/PatttF/SMK)

## 3. Recommended Application Architecture

```text
Application
    |
    +-- Controller abstraction
    |       +-- Keyboard events
    |       +-- Pad events
    |       +-- Encoder events
    |       +-- Transport events
    |       +-- LED configuration
    |       +-- Preset management
    |
    +-- MIDI mapping layer
    |
    +-- BLE MIDI protocol handler
    |       +-- Packet encoding
    |       +-- Packet decoding
    |       +-- Timestamp handling
    |
    +-- Proprietary protocol handler
    |       +-- Command encoding
    |       +-- Configuration management
    |       +-- Write queue / rate limiting
    |
    +-- BLE transport
            +-- Device discovery
            +-- Connection management
            +-- GATT service discovery
            +-- Notifications
            +-- Writes
            +-- Automatic reconnection
```

Keep the proprietary protocol handler independent of the standard MIDI implementation. The application should remain fully functional as an input-event consumer even when the proprietary interface is unavailable.

Discover optional device capabilities dynamically rather than relying exclusively on the advertised device name.

## 4. Implementation Libraries

| Platform | Library / API |
|---|---|
| Rust | `btleplug` |
| Python | `bleak` |
| macOS / iOS | CoreBluetooth / CoreMIDI |
| Android | BluetoothGatt / Android MIDI API |
| Linux | BlueZ / D-Bus |
| Windows | WinRT Bluetooth LE APIs |
| ESP32 | NimBLE / Espressif BLE MIDI |

Direct GATT access is preferable when both standard MIDI and proprietary configuration functionality are required.

## 5. References

- [Official BLE MIDI Specification](https://midi.org/midi-over-bluetooth-low-energy-ble-midi)
- [Reverse-engineered SMK protocol documentation](https://github.com/PatttF/SMK)
- [Zynthian BLE driver implementation](https://github.com/PatttF/SMK/blob/main/zynthian_ctrldev_sinco_smk25_bt.py)
- [Mixxx SMK-25 II controller mapping](https://mixxx-manual.netlify.app/2.7/en_gb/hardware/controllers/mvave_smk-25-ii)
- [OP-Z SMK-25 integration](https://github.com/tsoop-com/op-z-m-vave-smk-25)
- [Official M-VAVE software and firmware downloads](https://www.sincoaudio.com/download)
- [Espressif BLE MIDI implementation](https://components.espressif.com/components/espressif/ble_midi)
