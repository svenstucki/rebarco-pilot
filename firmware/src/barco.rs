//! Driver for the Barco LED strip.
//!
//! The strip is a receive-only RS485 device. Each frame is a 4-byte sync
//! pattern followed by 112 RGB triplets (one byte per channel), sent at
//! 500 kbaud 8N1. See `HARDWARE.md` for how this was worked out.

use esp_hal::{
    Async,
    gpio::Output,
    uart::{self, UartTx},
};

/// Number of pixels on one strip.
pub const LEDS: usize = 112;

/// Baud rate of the RS485 link.
pub const BAUD: u32 = 500_000;

/// Sync pattern that starts every frame.
const SYNC: [u8; 4] = [0x0F, 0xF1, 0x03, 0xF2];

/// Bytes on the wire per frame: sync + payload.
const FRAME_BYTES: usize = SYNC.len() + LEDS * 3;

#[derive(Clone, Copy, Default, PartialEq, Eq, defmt::Format)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Rgb = Rgb::new(0, 0, 0);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Per-channel maximum.
    pub const fn max(self, o: Rgb) -> Self {
        const fn m(a: u8, b: u8) -> u8 {
            if a > b { a } else { b }
        }
        Self::new(m(self.r, o.r), m(self.g, o.g), m(self.b, o.b))
    }

    /// Scale all channels by `level / 255`.
    pub const fn scale(self, level: u8) -> Self {
        const fn s(c: u8, l: u8) -> u8 {
            ((c as u16 * l as u16) / 255) as u8
        }
        Self::new(s(self.r, level), s(self.g, level), s(self.b, level))
    }
}

/// One full strip worth of pixels, in wire order.
pub type Frame = [Rgb; LEDS];

pub struct Barco<'d> {
    tx: UartTx<'d, Async>,
    /// RS485 transceiver driver enable (DE, presumably tied to /RE).
    _de: Output<'d>,
    buf: [u8; FRAME_BYTES],
}

impl<'d> Barco<'d> {
    /// `de` is driven high and kept high: the strip never talks back, so the
    /// transceiver can stay in transmit mode permanently.
    pub fn new(tx: UartTx<'d, Async>, mut de: Output<'d>) -> Self {
        de.set_high();
        let mut buf = [0u8; FRAME_BYTES];
        buf[..SYNC.len()].copy_from_slice(&SYNC);
        Self { tx, _de: de, buf }
    }

    /// UART settings for the strip link (8N1 is the default).
    pub fn uart_config() -> uart::Config {
        uart::Config::default().with_baudrate(BAUD)
    }

    /// Send one frame. Takes about 6.8 ms on the wire.
    pub async fn send(&mut self, frame: &Frame) -> Result<(), uart::TxError> {
        for (i, px) in frame.iter().enumerate() {
            let o = SYNC.len() + i * 3;
            self.buf[o] = px.r;
            self.buf[o + 1] = px.g;
            self.buf[o + 2] = px.b;
        }
        let mut data = &self.buf[..];
        while !data.is_empty() {
            let n = self.tx.write_async(data).await?;
            data = &data[n..];
        }
        self.tx.flush_async().await
    }
}
