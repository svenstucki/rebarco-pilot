//! MIDI events and the BLE-MIDI packet decoder.
//!
//! BLE-MIDI packet layout (MIDI over Bluetooth LE spec):
//!
//! ```text
//! header  ts-low  status data..  [ts-low] [status] data..  ...
//! 10tttttt 1ttttttt 1sssssss 0ddddddd
//! ```
//!
//! Every status byte is preceded by a timestamp byte (bit 7 set). A data
//! byte after a complete message continues with running status (with or
//! without a fresh timestamp byte). SysEx may span several packets.
//! Timestamps are ignored here: we react immediately.

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum MidiEvent {
    NoteOn { ch: u8, note: u8, vel: u8 },
    NoteOff { ch: u8, note: u8 },
    /// Polyphonic or channel aftertouch. `note` is `None` for channel pressure.
    Pressure { ch: u8, note: Option<u8>, value: u8 },
    ControlChange { ch: u8, cc: u8, value: u8 },
    ProgramChange { ch: u8, program: u8 },
    /// Centred at 0, range -8192..=8191.
    PitchBend { ch: u8, value: i16 },
    /// System real-time: 0xFA start, 0xFB continue, 0xFC stop, 0xF8 clock, ...
    RealTime(u8),
}

#[derive(Default)]
pub struct BleMidiParser {
    running: Option<u8>,
    data: [u8; 2],
    count: usize,
    in_sysex: bool,
    /// First bytes of the current SysEx message, for logging.
    sysex: [u8; 24],
    sysex_len: usize,
}

impl BleMidiParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Decode one BLE-MIDI packet (one GATT notification).
    pub fn feed(&mut self, packet: &[u8], mut emit: impl FnMut(MidiEvent)) {
        // Header byte: bit 7 set, bit 6 clear.
        let Some((&header, body)) = packet.split_first() else {
            return;
        };
        if header & 0xC0 != 0x80 {
            return;
        }

        // A byte with bit 7 set is a timestamp unless it directly follows a
        // timestamp, in which case it is a status byte.
        let mut after_ts = false;
        for &b in body {
            if b & 0x80 == 0 {
                // Data byte.
                after_ts = false;
                if self.in_sysex {
                    if self.sysex_len < self.sysex.len() {
                        self.sysex[self.sysex_len] = b;
                    }
                    self.sysex_len += 1;
                    continue;
                }
                if let Some(status) = self.running {
                    self.data[self.count] = b;
                    self.count += 1;
                    if self.count == data_len(status) {
                        self.count = 0;
                        if let Some(ev) = decode(status, self.data) {
                            emit(ev);
                        }
                    }
                }
                continue;
            }

            if !after_ts {
                after_ts = true; // timestamp-low byte
                continue;
            }
            after_ts = false;

            // Status byte.
            match b {
                0xF8..=0xFF => emit(MidiEvent::RealTime(b)), // keeps running status
                0xF7 => {
                    if self.in_sysex {
                        let n = self.sysex_len.min(self.sysex.len());
                        defmt::info!(
                            "sysex ({} bytes): F0 {=[u8]:02x} F7",
                            self.sysex_len,
                            &self.sysex[..n]
                        );
                    }
                    self.in_sysex = false;
                }
                _ if self.in_sysex => {}
                0xF0 => {
                    self.in_sysex = true;
                    self.sysex_len = 0;
                    self.running = None;
                }
                _ => {
                    // Channel message or system common. System common data
                    // is collected and then dropped by `decode`.
                    self.running = Some(b);
                    self.count = 0;
                    if data_len(b) == 0 {
                        defmt::info!("system message {=u8:02x}", b);
                        self.running = None;
                    }
                }
            }
        }
    }
}

fn data_len(status: u8) -> usize {
    match status & 0xF0 {
        0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 2,
        0xC0 | 0xD0 => 1,
        _ => match status {
            0xF1 | 0xF3 => 1,
            0xF2 => 2,
            _ => 0,
        },
    }
}

fn decode(status: u8, d: [u8; 2]) -> Option<MidiEvent> {
    let ch = status & 0x0F;
    Some(match status & 0xF0 {
        0x80 => MidiEvent::NoteOff { ch, note: d[0] },
        0x90 if d[1] == 0 => MidiEvent::NoteOff { ch, note: d[0] },
        0x90 => MidiEvent::NoteOn { ch, note: d[0], vel: d[1] },
        0xA0 => MidiEvent::Pressure { ch, note: Some(d[0]), value: d[1] },
        0xB0 => MidiEvent::ControlChange { ch, cc: d[0], value: d[1] },
        0xC0 => MidiEvent::ProgramChange { ch, program: d[0] },
        0xD0 => MidiEvent::Pressure { ch, note: None, value: d[0] },
        0xE0 => MidiEvent::PitchBend {
            ch,
            value: (((d[1] as i16) << 7) | d[0] as i16) - 8192,
        },
        _ => return None,
    })
}
