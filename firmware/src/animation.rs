//! Sample animations for the strip. Each one renders a full frame for a
//! given tick (frame counter); no state is kept between frames.

use crate::barco::{Frame, LEDS, Rgb};

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Animation {
    /// Brightness ramp in white, same as mode 0 of the old C firmware.
    Gradient,
    /// Scrolling rainbow.
    Rainbow,
    /// A bouncing comet with a fading tail.
    Comet,
    /// The whole strip breathing in a slowly shifting colour.
    Breathe,
    /// Whole strip pulses: 1× red, 2× green, 3× blue, 4× white, then repeats.
    /// Checks channel order and the full brightness range.
    ChannelTest,
}

impl Animation {
    pub const ALL: [Animation; 5] = [
        Animation::Gradient,
        Animation::Rainbow,
        Animation::Comet,
        Animation::Breathe,
        Animation::ChannelTest,
    ];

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
            Animation::Gradient => Rgb::new(40, 40, 40),
            Animation::Rainbow => Rgb::new(0, 60, 0),
            Animation::Comet => Rgb::new(0, 0, 60),
            Animation::Breathe => Rgb::new(60, 0, 40),
            Animation::ChannelTest => Rgb::new(60, 60, 0),
        }
    }

    pub fn render(self, tick: u32, out: &mut Frame) {
        match self {
            Animation::Gradient => gradient(out),
            Animation::Rainbow => rainbow(tick, out),
            Animation::Comet => comet(tick, out),
            Animation::Breathe => breathe(tick, out),
            Animation::ChannelTest => channel_test(tick, out),
        }
    }
}

/// Length of one pulse in frames (at 50 fps: 2 s, i.e. 0.5 Hz). Kept slow on
/// purpose: photosensitivity guidelines put the risk at about 3 flashes/s and
/// above.
const PULSE_TICKS: u32 = 100;
/// Dark pause after each colour group, in frames (0.5 s).
const GROUP_GAP_TICKS: u32 = 25;

fn channel_test(tick: u32, out: &mut Frame) {
    const GROUPS: [(Rgb, u32); 4] = [
        (Rgb::new(255, 0, 0), 1),
        (Rgb::new(0, 255, 0), 2),
        (Rgb::new(0, 0, 255), 3),
        (Rgb::new(255, 255, 255), 4),
    ];
    const CYCLE: u32 = {
        let mut total = 0;
        let mut i = 0;
        while i < GROUPS.len() {
            total += GROUPS[i].1 * PULSE_TICKS + GROUP_GAP_TICKS;
            i += 1;
        }
        total
    };

    let mut t = tick % CYCLE;
    for (colour, pulses) in GROUPS {
        let group = pulses * PULSE_TICKS;
        if t < group {
            out.fill(colour.scale(sine_pulse(t % PULSE_TICKS, PULSE_TICKS)));
            return;
        }
        if t < group + GROUP_GAP_TICKS {
            break;
        }
        t -= group + GROUP_GAP_TICKS;
    }
    out.fill(Rgb::BLACK);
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

fn gradient(out: &mut Frame) {
    for (i, px) in out.iter_mut().enumerate() {
        let v = (i * 2) as u8;
        *px = Rgb::new(v, v, v);
    }
}

fn rainbow(tick: u32, out: &mut Frame) {
    for (i, px) in out.iter_mut().enumerate() {
        let hue = ((i * 256 / LEDS) as u32 + tick * 2) as u8;
        *px = hsv(hue, 255, 255);
    }
}

fn comet(tick: u32, out: &mut Frame) {
    const TAIL: usize = 20;
    let period = 2 * (LEDS - 1);
    let p = (tick as usize) % period;
    let (head, dir) = if p < LEDS { (p, 1isize) } else { (period - p, -1) };
    let colour = hsv((tick / 4) as u8, 255, 255);

    for (i, px) in out.iter_mut().enumerate() {
        // Distance behind the head, in the direction we came from.
        let behind = (head as isize - i as isize) * dir;
        *px = if (0..TAIL as isize).contains(&behind) {
            let level = 255 - (behind as usize * 255 / TAIL) as u8;
            colour.scale(gamma(level))
        } else {
            Rgb::BLACK
        };
    }
}

fn breathe(tick: u32, out: &mut Frame) {
    // Triangle wave 0..=255..=0 over 256 ticks, then gamma for a soft feel.
    let t = (tick % 256) as u8;
    let tri = if t < 128 { t * 2 } else { (255 - t) * 2 };
    let colour = hsv((tick / 8) as u8, 200, 255).scale(gamma(tri));
    out.fill(colour);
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
