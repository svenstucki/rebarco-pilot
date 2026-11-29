//! Sample animations for the strip. Each one renders a full frame for a
//! given tick (frame counter); no state is kept between frames.

use crate::barco::{Frame, LEDS, Rgb};

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Animation {
    /// Scrolling rainbow.
    Rainbow,
    /// Three comets of different colours and speeds bouncing along the
    /// strip, with glowing embers in their tails.
    Comet,
    /// The arms breathe one after another, so the light rolls from arm 1 to
    /// arm 4; colours drift slowly and never go fully dark.
    Breathe,
}

impl Animation {
    pub const ALL: [Animation; 3] = [Animation::Rainbow, Animation::Comet, Animation::Breathe];

    pub fn from_index(i: usize) -> Self {
        Self::ALL[i % Self::ALL.len()]
    }

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|a| *a == self).unwrap_or(0);
        Self::from_index(i + 1)
    }

    /// Colour shown on the status LED while this animation runs.
    pub fn status_colour(self) -> Rgb {
        match self {
            Animation::Rainbow => Rgb::new(0, 60, 0),
            Animation::Comet => Rgb::new(0, 0, 60),
            Animation::Breathe => Rgb::new(60, 0, 40),
        }
    }

    pub fn render(self, tick: u32, out: &mut Frame) {
        match self {
            Animation::Rainbow => rainbow(tick, out),
            Animation::Comet => comet(tick, out),
            Animation::Breathe => breathe(tick, out),
        }
    }
}

/// One full sine period mapped to brightness: 0 → 255 → 0 as `p` goes from
/// 0 to `n`. Computes (1 − cos 2πx) / 2 = sin²(πx) with Bhaskara's
/// approximation sin(πx) ≈ 16x(1−x) / (5 − 4x(1−x)), error < 0.2 %.
fn sine_pulse(p: u32, n: u32) -> u8 {
    let u = (p * (n - p)) as u64; // x(1−x), scaled by n²
    let num = 16 * u;
    let den = 5 * (n as u64 * n as u64) - 4 * u;
    ((255 * num * num) / (den * den)) as u8
}

fn rainbow(tick: u32, out: &mut Frame) {
    for (i, px) in out.iter_mut().enumerate() {
        let hue = ((i * 256 / LEDS) as u32 + tick * 2) as u8;
        *px = hsv(hue, 255, 255);
    }
}

/// Strip layout: four arms of 28 LEDs, arm 1 at the connector.
const ARM: usize = 28;

fn comet(tick: u32, out: &mut Frame) {
    // (speed in 1/256 px per frame, hue offset)
    const COMETS: [(u32, u8); 3] = [(230, 0), (330, 85), (150, 170)];
    const TAIL: i32 = 22 * 256; // 8.8 px
    let span = (LEDS as i32 - 1) * 256;
    let mut acc = [[0u16; 3]; LEDS];

    for (n, (speed, hue)) in COMETS.into_iter().enumerate() {
        // Bounce: triangle wave over twice the strip length, sub-pixel.
        let p = ((tick as u64 * speed as u64 + n as u64 * 9000) % (2 * span as u64)) as i32;
        let (head, dir) = if p < span { (p, 1) } else { (2 * span - p, -1) };
        let colour = hsv(hue.wrapping_add((tick / 6) as u8), 230, 255);
        for (i, a) in acc.iter_mut().enumerate() {
            // Distance behind the head (8.8 px), in the direction it came from.
            let behind = (head - i as i32 * 256) * dir;
            let lvl = if (-256..0).contains(&behind) {
                // Leading edge: anti-aliased over one pixel.
                (256 + behind) as u32 * 255 / 256
            } else if (0..TAIL).contains(&behind) {
                let f = 255 - (behind as u32 * 255 / TAIL as u32);
                let mut l = gamma(f as u8) as u32;
                // Embers: some tail pixels flicker brighter.
                if behind > 3 * 256 && hash(i as u32 * 31 + n as u32, tick / 3).is_multiple_of(5) {
                    l = (l * 2 + 30).min(255);
                }
                l
            } else {
                0
            };
            if lvl > 0 {
                a[0] += colour.r as u16 * lvl as u16 / 255;
                a[1] += colour.g as u16 * lvl as u16 / 255;
                a[2] += colour.b as u16 * lvl as u16 / 255;
            }
        }
    }
    for (px, a) in out.iter_mut().zip(acc) {
        // Faint blue night sky so the strip is never fully off.
        *px = Rgb::new(a[0].min(255) as u8, a[1].min(255) as u8, (a[2] + 10).min(255) as u8);
    }
}

fn breathe(tick: u32, out: &mut Frame) {
    // 6 s per breath; each arm lags the previous one by a quarter breath,
    // so the light rolls along the arms.
    const PERIOD: u32 = 300;
    for (i, px) in out.iter_mut().enumerate() {
        let arm = (i / ARM) as u32;
        let along = (i % ARM) as u32;
        // A little lag along the arm too, so it swells outwards.
        let t = (tick + PERIOD - arm * PERIOD / 4 - along * 2) % PERIOD;
        let level = 14 + sine_pulse(t, PERIOD) as u32 * 241 / 255;
        let hue = ((tick / 12) + arm * 18 + along) as u8;
        *px = hsv(hue, 220, 255).scale(gamma(level as u8).max(12));
    }
}

/// Small integer hash for flicker without keeping state.
fn hash(a: u32, b: u32) -> u32 {
    let mut x = a.wrapping_mul(0x9E37_79B1) ^ b.wrapping_mul(0x85EB_CA77);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^ (x >> 12)
}

/// Cheap perceptual correction (gamma 2): `v² / 255`.
pub fn gamma(v: u8) -> u8 {
    ((v as u16 * v as u16) / 255) as u8
}

/// Integer HSV to RGB, all components 0..=255.
pub fn hsv(h: u8, s: u8, v: u8) -> Rgb {
    if s == 0 {
        return Rgb::new(v, v, v);
    }
    let region = h / 43;
    let rem = (h - region * 43) as u16 * 6;
    let (v16, s16) = (v as u16, s as u16);
    let p = (v16 * (255 - s16) / 255) as u8;
    let q = (v16 * (255 - (s16 * rem) / 255) / 255) as u8;
    let t = (v16 * (255 - (s16 * (255 - rem)) / 255) / 255) as u8;
    match region {
        0 => Rgb::new(v, t, p),
        1 => Rgb::new(q, v, p),
        2 => Rgb::new(p, v, t),
        3 => Rgb::new(p, q, v),
        4 => Rgb::new(t, p, v),
        _ => Rgb::new(v, p, q),
    }
}
