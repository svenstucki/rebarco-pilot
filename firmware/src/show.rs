//! The MIDI light show.
//!
//! The strip is one straight row of 112 LEDs, connector end = pixel 0.
//! Internally it is four 28-LED segments ("arms", not visible from the
//! front); the status display uses the first two as quarters of the strip.
//!
//! While there is no keyboard, only arm 1 is lit and shows the BLE link
//! state: its first 3 LEDs hold a steady state colour, the rest animates.
//!
//! | Link        | Arm 1                                                     |
//! |-------------|-----------------------------------------------------------|
//! | Scanning    | blue; a comet sweeps back and forth (3 s round trip)     |
//! | Connecting  | amber; bars close in from both ends, once per second     |
//! | Connected   | green wipe, while arm 2 shows the keyboard battery (4 s) |
//! | Lost        | red, shrinking and fading over 2 s, then scanning again   |
//!
//! Battery gauge (arm 2): dim white markers at both ends of the 0–100 %
//! range, a bar filling from the connector side, red → yellow → green by
//! level. If the level can't be read, only the markers blink.
//!
//! After that intro the full strip is the visualizer until disconnect.
//!
//! When connected, keyboard input drives the strip:
//!
//! - **Keys**: a glowing blob per note. Position follows pitch (4 octaves
//!   across the strip, wrapping), colour follows the pitch class, brightness
//!   follows velocity. Firmer hits (velocity > 70) also throw out a ripple,
//!   brighter and faster the harder you hit.
//! - **Pads** (notes 36–51 on MIDI channel 10):
//!   - Bottom row: pad n (from the left) owns section n of the strip, an
//!     eighth (14 LEDs) each (pad 1 at the connector). A hit lights the section and
//!     throws a ripple from it.
//!   - Pad pressure (channel aftertouch) holds or swells that section.
//!   - Top row: whole-strip scenes, left to right: red, amber, green, cyan
//!     and blue wash, rainbow sweep, rainbow burst from the middle,
//!     four rainbows spinning along the strip. A scene stays on while the pad is
//!     held and fades out after release. Velocity is ignored and each pad
//!     has a 1 s cooldown, since the pads are hard to play evenly.
//!   - The keyboard's preset sends note 43 for both top pad 4 and bottom
//!     pad 8, so bottom pad 8 also fires the cyan wash.
//! - **Pitch bend**: pushes all notes left or right.
//! - **Mod wheel**: moving it throws white sparkles, which die down about a
//!   second after it stops. **Aftertouch** sparkles while you press.
//! - **Sustain (CC64)**: notes keep glowing until released.
//!   Notes held longer than 20 s are released anyway, in case a NoteOff got lost.
//! - **Other knobs (CCs)**: picked by `cc % 4`: base hue, release time, blob
//!   width, background glow.
//! - **Program change**: shifts the palette and flashes.
//! - **Start / Stop** (MIDI real-time): rainbow burst / everything fades.
//! - **Idle for 10 s**: the background slowly breathes so you can tell it is
//!   still connected.

use crate::animation::{gamma, hsv};
use crate::barco::{Frame, LEDS, Rgb};
use crate::ble::Link;
use crate::midi::MidiEvent;

const N: i32 = LEDS as i32;

/// LEDs per arm; arm 1 = pixels 0..28 (connector end), arm 2 = 28..56.
const ARM: usize = 28;
/// Steady state-colour LEDs at the start of arm 1.
const STATE_PX: usize = 3;
/// Animated part of arm 1 (one dark pixel after the state LEDs).
const ANIM: core::ops::Range<usize> = STATE_PX + 1..ARM;
/// Connect intro (status + battery) length: 4 s.
const INTRO_TICKS: u32 = 200;
/// Fixed point: 8 fractional bits.
const FP: i32 = 256;

const IDLE_TICKS: u32 = 500; // 10 s at 50 fps
const PADS_CHANNEL: u8 = 9; // MIDI channel 10
const MAX_HOLD_TICKS: u32 = 1000; // 20 s
/// Key velocity above which a note also throws a ripple.
const RIPPLE_VEL: u8 = 70;
/// A top-row pad can't retrigger its scene for this long (pads bounce).
const SCENE_COOLDOWN: u32 = 50; // 1 s
/// Fade-out after the pad is released.
const SCENE_FADE: u32 = 70; // 1.4 s
/// Time for one pass of the rainbow sweep (it repeats while held).
const SWEEP_TICKS: u32 = 75; // 1.5 s

/// One-shot whole-strip scenes on the top-row pads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    /// The whole strip fades in and out in one colour.
    Wash(Rgb),
    /// A rainbow band runs from the connector to the far end.
    RainbowSweep,
    /// A rainbow grows from the middle of the strip out to both ends.
    RainbowBurst,
    /// Four rainbows spinning along the strip.
    RainbowSpin,
}

/// Top-row pads, left to right.
const SCENES: [Scene; 8] = [
    Scene::Wash(Rgb::new(255, 0, 0)),   // red
    Scene::Wash(Rgb::new(255, 140, 0)), // amber
    Scene::Wash(Rgb::new(0, 255, 0)),   // green
    Scene::Wash(Rgb::new(0, 200, 255)), // cyan
    Scene::Wash(Rgb::new(0, 0, 255)),   // blue
    Scene::RainbowSweep,
    Scene::RainbowBurst,
    Scene::RainbowSpin,
];

#[derive(Clone, Copy)]
struct ActiveScene {
    scene: Scene,
    note: u8,
    /// Frames since the pad was hit.
    t: u32,
    /// Frames since the pad was released, `None` while it is held.
    released: Option<u32>,
}

#[derive(Clone, Copy, Default)]
struct Voice {
    active: bool,
    note: u8,
    held: bool,
    /// Brightness, 8.8 fixed point (0..=255.0).
    level: i32,
    hue: u8,
    /// Position in pixels, 8.8 fixed point.
    pos: i32,
    /// Frames since note-on.
    age: u32,
}

#[derive(Clone, Copy, Default)]
struct Ripple {
    active: bool,
    centre: i32, // 8.8 px
    radius: i32, // 8.8 px
    speed: i32,  // 8.8 px per frame
    colour: Rgb,
    level: i32, // 8.8
}

pub struct Show {
    link: Link,
    since: u32,
    tick: u32,
    last_input: u32,
    rng: u32,
    voices: [Voice; 12],
    ripples: [Ripple; 8],
    // Controller-driven parameters.
    hue_offset: u8,
    release: i32, // per-frame decay factor for released notes, /256
    width: i32,   // blob half-width in px
    glow: u8,
    // Last hit pad: zone centre (8.8 px), colour, level (8.8), pressure.
    pad_centre: i32,
    pad_colour: Rgb,
    pad_level: i32,
    pad_pressure: u8,
    /// Running top-row scene.
    scene: Option<ActiveScene>,
    /// Tick at which each top-row pad last fired.
    scene_fired: [u32; 8],
    /// Pad pressure applies to the bottom-row section (not after a top pad).
    pressure_to_pad: bool,
    /// Sparkle energy from mod-wheel movement; decays every frame.
    sparkle: u16,
    last_mod: u8,
    pressure: u8,
    bend: i32, // -8192..=8191
    sustain: bool,
}

impl Show {
    pub fn new() -> Self {
        Self {
            link: Link::Starting,
            since: 0,
            tick: 0,
            last_input: 0,
            rng: 0x2545_F491,
            voices: [Voice::default(); 12],
            ripples: [Ripple::default(); 8],
            hue_offset: 0,
            release: 228,
            width: 4,
            glow: 14,
            pad_centre: 0,
            pad_colour: Rgb::BLACK,
            pad_level: 0,
            pad_pressure: 0,
            scene: None,
            scene_fired: [0; 8],
            pressure_to_pad: false,
            sparkle: 0,
            last_mod: 0,
            pressure: 0,
            bend: 0,
            sustain: false,
        }
    }

    pub fn set_link(&mut self, link: Link) {
        if link == self.link {
            return;
        }
        self.link = link;
        self.since = 0;
        if link == Link::Connected {
            self.voices = [Voice::default(); 12];
            self.ripples = [Ripple::default(); 8];
            self.last_input = self.tick;
        }
    }

    /// Colour for the controller's status LED.
    pub fn status_colour(&self) -> Rgb {
        match self.link {
            Link::Starting => Rgb::new(30, 30, 30),
            Link::Scanning => Rgb::new(0, 0, 80),
            Link::Connecting => Rgb::new(80, 40, 0),
            Link::Connected => Rgb::new(0, 80, 0),
            Link::Lost => Rgb::new(80, 0, 0),
        }
    }

    pub fn handle(&mut self, ev: MidiEvent) {
        self.last_input = self.tick;
        match ev {
            MidiEvent::NoteOn { ch: PADS_CHANNEL, note, vel } => {
                let (top, col) = pad_layout(note);
                // Pressure is per channel, so it belongs to the last pad hit.
                self.pad_pressure = 0;
                self.pressure_to_pad = !top;
                if top {
                    self.fire_scene(col, note);
                } else {
                    // Bottom row: pad n lights section n (an eighth of the strip, 14 px).
                    let lvl = vel_level(vel);
                    let hue = self.hue_offset.wrapping_add(160).wrapping_add(col * 14);
                    let colour = hsv(hue, 255, 255);
                    self.pad_centre = (col as i32 * 2 + 1) * N * FP / 16;
                    self.pad_colour = colour;
                    self.pad_level = lvl as i32 * FP;
                    self.ripple(self.pad_centre, colour.scale(lvl), FP + vel as i32 * 2);
                }
            }
            MidiEvent::NoteOn { note, vel, .. } => {
                let pos = note_pos(note);
                let hue = ((note % 12) as u16 * 256 / 12) as u8;
                let slot = self.free_voice();
                self.voices[slot] = Voice {
                    active: true,
                    note,
                    held: true,
                    level: vel_level(vel) as i32 * FP,
                    hue,
                    pos,
                    age: 0,
                };
                // Measured on the SMK-25 II: median velocity ~68, 90 % below ~99.
                if vel > RIPPLE_VEL {
                    let strength = ((vel - RIPPLE_VEL) as u16 * 255 / (127 - RIPPLE_VEL) as u16) as u8;
                    let c = hsv(hue.wrapping_add(self.hue_offset), 180, 255)
                        .scale(80 + (strength as u16 * 175 / 255) as u8);
                    self.ripple(pos, c, FP + strength as i32 * 2);
                }
            }
            MidiEvent::NoteOff { ch: PADS_CHANNEL, note } => {
                if let Some(s) = self.scene.as_mut().filter(|s| s.note == note && s.released.is_none()) {
                    s.released = Some(0);
                }
            }
            MidiEvent::NoteOff { note, .. } => {
                for v in self.voices.iter_mut().filter(|v| v.active && v.note == note) {
                    v.held = false;
                }
            }
            MidiEvent::ControlChange { cc: 1, value, .. } => {
                let delta = value.abs_diff(self.last_mod) as u16;
                self.last_mod = value;
                self.sparkle = (self.sparkle + delta * 12).min(255);
            }
            MidiEvent::ControlChange { cc: 64, value, .. } => self.sustain = value >= 64,
            MidiEvent::ControlChange { cc, value, .. } => match cc % 4 {
                0 => self.hue_offset = value.wrapping_mul(2),
                1 => self.release = 200 + value as i32 * 52 / 127, // 200 (short) ..252 (long)
                2 => self.width = 1 + value as i32 * 11 / 127,     // 1..12 px
                _ => self.glow = value / 2,
            },
            MidiEvent::Pressure { ch: PADS_CHANNEL, value, .. } => {
                if self.pressure_to_pad {
                    self.pad_pressure = value.saturating_mul(2);
                }
            }
            MidiEvent::Pressure { value, .. } => self.pressure = value.saturating_mul(2),
            MidiEvent::PitchBend { value, .. } => self.bend = value as i32,
            MidiEvent::ProgramChange { .. } => {
                self.hue_offset = self.hue_offset.wrapping_add(43);
                self.ripple(N / 2 * FP, Rgb::new(255, 255, 255), 4 * FP);
            }
            MidiEvent::RealTime(0xFA | 0xFB) => {
                for (i, speed) in [FP, 3 * FP / 2, 2 * FP].into_iter().enumerate() {
                    let c = hsv(self.hue_offset.wrapping_add(i as u8 * 85), 255, 255);
                    self.ripple(0, c, speed);
                }
            }
            MidiEvent::RealTime(0xFC) => {
                self.sustain = false;
                for v in self.voices.iter_mut() {
                    v.held = false;
                }
            }
            MidiEvent::RealTime(_) => {}
        }
    }

    pub fn render(&mut self, out: &mut Frame) {
        self.tick = self.tick.wrapping_add(1);
        self.since = self.since.saturating_add(1);
        match self.link {
            Link::Starting | Link::Scanning => self.scanning(out),
            Link::Connecting => self.connecting(out),
            Link::Lost => self.lost(out),
            Link::Connected if self.since < INTRO_TICKS => self.connected_intro(out),
            Link::Connected => {
                if self.since == INTRO_TICKS {
                    // Hand over to the visualizer: ripples out from the connector.
                    self.ripple(0, Rgb::new(0, 255, 60), 2 * FP);
                    self.ripple(0, Rgb::new(0, 120, 255), 3 * FP / 2);
                }
                self.visualizer(out)
            }
        }
    }

    // --- Link-state animations --------------------------------------------

    /// Clear the strip and light the state LEDs of arm 1.
    fn status_base(out: &mut Frame, colour: Rgb) {
        out.fill(Rgb::BLACK);
        out[..STATE_PX].fill(colour.scale(150));
    }

    fn scanning(&self, out: &mut Frame) {
        const BLUE: Rgb = Rgb::new(0, 60, 255);
        const TAIL: i32 = 8;
        Self::status_base(out, BLUE);
        // Comet bouncing through the animated part, 3 s round trip.
        let len = ANIM.len() as i32;
        let period = 2 * (len - 1);
        let p = (self.since * period as u32 / 150) as i32 % period;
        let (head, dir) = if p < len { (p, 1) } else { (period - p, -1) };
        for (i, px) in out[ANIM].iter_mut().enumerate() {
            let behind = (head - i as i32) * dir;
            let lvl = if (0..TAIL).contains(&behind) { 220 - behind * 200 / TAIL } else { 0 };
            *px = BLUE.scale(gamma(lvl.max(0) as u8)).max(Rgb::new(0, 0, 10));
        }
    }

    fn connecting(&self, out: &mut Frame) {
        const AMBER: Rgb = Rgb::new(255, 110, 0);
        Self::status_base(out, AMBER);
        // Bars grow from both ends of the animated part to its centre, 1/s.
        let len = ANIM.len() as i32;
        let reach = (self.since % 50) as i32 * (len / 2) / 50;
        for (i, px) in out[ANIM].iter_mut().enumerate() {
            let d = (i as i32).min(len - 1 - i as i32);
            *px = if d <= reach {
                AMBER.scale(gamma((255 - (reach - d) * 150 / (len / 2)) as u8))
            } else {
                Rgb::new(10, 4, 0)
            };
        }
    }

    fn lost(&self, out: &mut Frame) {
        const RED: Rgb = Rgb::new(255, 0, 0);
        Self::status_base(out, RED);
        // Red, shrinking towards the middle of the animated part over 2 s.
        let t = self.since.min(100) as i32;
        let lvl = 200 - t * 2;
        let len = ANIM.len() as i32;
        let half = (len / 2) * (100 - t) / 100;
        for (i, px) in out[ANIM].iter_mut().enumerate() {
            if (i as i32 - len / 2).abs() <= half && lvl > 0 {
                *px = RED.scale(gamma(lvl as u8));
            }
        }
    }

    fn connected_intro(&self, out: &mut Frame) {
        const GREEN: Rgb = Rgb::new(0, 255, 60);
        Self::status_base(out, GREEN);
        let t = self.since;
        // Fade everything out over the last 0.6 s of the intro.
        let fade = if t + 30 > INTRO_TICKS { ((INTRO_TICKS - t) * 255 / 30) as u8 } else { 255 };

        // Arm 1: green wipe from the connector over 0.5 s, then hold.
        let wiped = (t as usize * ANIM.len() / 25).min(ANIM.len());
        for px in out[ANIM][..wiped].iter_mut() {
            *px = GREEN.scale(120);
        }

        // Arm 2: battery gauge between two end markers.
        let marker = Rgb::new(60, 60, 60);
        let first = ARM;
        let last = 2 * ARM - 1;
        let inner = first + 1..last; // 26 px of bar
        match crate::ble::battery() {
            Some(level) => {
                out[first] = marker;
                out[last] = marker;
                let full = inner.len() * level as usize / 100;
                // Fill over 1 s, starting after the wipe.
                let grown = (t.saturating_sub(25) as usize * inner.len() / 50).min(full);
                let colour = hsv((level as u16 * 85 / 100) as u8, 255, 255); // red..green
                for px in out[inner][..grown].iter_mut() {
                    *px = colour.scale(170);
                }
            }
            None => {
                // Unknown level: markers blink.
                if (t / 15).is_multiple_of(2) {
                    out[first] = marker;
                    out[last] = marker;
                }
            }
        }

        if fade < 255 {
            for px in out.iter_mut() {
                *px = px.scale(fade);
            }
        }
    }

    // --- Visualizer -------------------------------------------------------

    fn visualizer(&mut self, out: &mut Frame) {
        let mut acc = [[0u16; 3]; LEDS];

        // Background glow, drifting slowly; breathes when idle.
        let idle = self.tick.wrapping_sub(self.last_input) > IDLE_TICKS;
        let mut glow = self.glow as u32;
        if idle {
            let t = self.tick % 300; // 6 s
            let tri = if t < 150 { t } else { 300 - t };
            glow = glow.max(10) + tri * 30 / 150;
        }
        let bg = hsv(self.hue_offset.wrapping_add((self.tick / 16) as u8), 255, 255)
            .scale(glow.min(255) as u8);
        for a in acc.iter_mut() {
            add(a, bg, 255);
        }

        // Last pad's zone: a soft block of light that fades, or swells with pressure.
        self.pad_level = (self.pad_level * 240 / 256).max(self.pad_pressure as i32 * FP);
        self.render_scene(&mut acc);

        if self.pad_level >= FP {
            let half = N * FP / 16; // zone half-width, 8.8 px
            let lvl = (self.pad_level / FP) as u32;
            for (x, a) in acc.iter_mut().enumerate() {
                let d = (x as i32 * FP - self.pad_centre).abs();
                if d < half {
                    let f = (half - d) as u32 * 255 / half as u32;
                    add(a, self.pad_colour, (lvl * f.min(160) / 160).min(255) as u16);
                }
            }
        }

        // Notes.
        let bend_px = self.bend * 12 * FP / 8192;
        let width = self.width;
        for v in self.voices.iter_mut().filter(|v| v.active) {
            let colour = hsv(v.hue.wrapping_add(self.hue_offset), 230, 255);
            let centre = v.pos + bend_px;
            let lvl = (v.level / FP) as u16;
            let c = centre / FP;
            for x in (c - width)..=(c + width) {
                if !(0..N).contains(&x) {
                    continue;
                }
                let d = (x * FP - centre).abs(); // 8.8 px
                let w = width * FP + FP / 2;
                if d >= w {
                    continue;
                }
                let f = ((w - d) * 255 / w) as u16; // linear falloff
                add(&mut acc[x as usize], colour, (lvl as u32 * f as u32 * f as u32 / 65025) as u16);
            }
            // Held notes sink slowly to ~half; released ones fade by `release`.
            v.age += 1;
            if v.age > MAX_HOLD_TICKS {
                v.held = false;
            }
            v.level = if (v.held || self.sustain) && v.age <= MAX_HOLD_TICKS {
                (v.level * 254 / 256).max(110 * FP)
            } else {
                v.level * self.release / 256
            };
            if v.level < FP {
                v.active = false;
            }
        }

        // Ripples: a bright 3 px ring travelling outwards from the centre.
        for r in self.ripples.iter_mut().filter(|r| r.active) {
            let lvl = (r.level / FP) as u16;
            for side in [-1, 1] {
                let x = (r.centre + side * r.radius) / FP;
                for dx in -1..=1 {
                    let xx = x + dx;
                    if (0..N).contains(&xx) {
                        let f = if dx == 0 { lvl } else { lvl / 3 };
                        add(&mut acc[xx as usize], r.colour, f);
                    }
                }
            }
            r.radius += r.speed;
            r.level = r.level * 245 / 256;
            if r.level < 4 * FP || r.radius > N * FP {
                r.active = false;
            }
        }

        // Sparkles from mod-wheel movement and aftertouch.
        let count = self.sparkle.max(self.pressure as u16) as u32 / 24;
        self.sparkle = self.sparkle * 235 / 256;
        for _ in 0..count {
            let i = (self.rand() % LEDS as u32) as usize;
            let lvl = 100 + (self.rand() % 156) as u16;
            add(&mut acc[i], Rgb::new(255, 255, 255), lvl);
        }

        for (px, a) in out.iter_mut().zip(acc.iter()) {
            *px = Rgb::new(a[0].min(255) as u8, a[1].min(255) as u8, a[2].min(255) as u8);
        }
    }

    /// Top-row pad `col` pressed: start its scene unless it fired recently.
    /// It stays on while the pad is held and fades after release.
    /// Velocity is ignored on purpose: the pads are hard to play evenly.
    fn fire_scene(&mut self, col: u8, note: u8) {
        let col = col as usize % 8;
        if self.tick.wrapping_sub(self.scene_fired[col]) < SCENE_COOLDOWN {
            return;
        }
        self.scene_fired[col] = self.tick;
        self.scene = Some(ActiveScene { scene: SCENES[col], note, t: 0, released: None });
    }

    fn render_scene(&mut self, acc: &mut [[u16; 3]; LEDS]) {
        let Some(s) = self.scene.as_mut() else { return };
        // A lost NoteOff must not keep the scene on forever.
        if s.released.is_none() && s.t > MAX_HOLD_TICKS {
            s.released = Some(0);
        }
        let fade = s.released.unwrap_or(0);
        if fade >= SCENE_FADE {
            self.scene = None;
            return;
        }
        let (scene, t) = (s.scene, s.t);
        s.t += 1;
        if let Some(r) = s.released.as_mut() {
            *r += 1;
        }
        // Envelope: quick rise (0.1 s), full while held, fade after release.
        let rise = (t * 51).min(255);
        let env = (rise * (SCENE_FADE - fade) / SCENE_FADE) as u16;
        let rainbow = |x: i32, shift: u32| {
            hsv(self.hue_offset.wrapping_add((x * 256 / N) as u8).wrapping_add(shift as u8), 255, 255)
        };
        match scene {
            Scene::Wash(colour) => {
                for a in acc.iter_mut() {
                    add(a, colour, env * 3 / 4);
                }
            }
            Scene::RainbowSweep => {
                // Band head moves over the strip plus its own width.
                const BAND: i32 = 24;
                let head = ((t % SWEEP_TICKS) as i32 * (N + BAND) / SWEEP_TICKS as i32) - BAND / 2;
                for (x, a) in acc.iter_mut().enumerate() {
                    let d = (x as i32 - head).abs();
                    if d < BAND / 2 {
                        let lvl = ((BAND / 2 - d) * 400 / BAND).min(220) as u16;
                        add(a, rainbow(x as i32, 0), lvl * env / 255);
                    }
                }
            }
            Scene::RainbowBurst => {
                // Edge reaches both ends after 0.8 s; hue follows the distance
                // from the middle, so the colours mirror around it.
                let reach = (t as i32 * (N / 2) / 40).min(N / 2);
                for (x, a) in acc.iter_mut().enumerate() {
                    let d = (x as i32 - N / 2).abs();
                    if d <= reach {
                        let edge = if reach - d < 3 && reach < N / 2 { 255 } else { 0 };
                        add(a, rainbow(d * 2, 0), (env * 3 / 4).max(edge));
                    }
                }
            }
            Scene::RainbowSpin => {
                // Four rainbows along the strip, turning about once a second.
                for (x, a) in acc.iter_mut().enumerate() {
                    let pos = (x % ARM) as i32 * N / ARM as i32;
                    add(a, rainbow(pos, t * 5), env * 3 / 4);
                }
            }
        }
    }

    fn free_voice(&self) -> usize {
        self.voices
            .iter()
            .position(|v| !v.active)
            .unwrap_or_else(|| {
                // Steal the quietest voice.
                self.voices
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, v)| v.level)
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            })
    }

    fn ripple(&mut self, centre: i32, colour: Rgb, speed: i32) {
        let slot = self
            .ripples
            .iter()
            .position(|r| !r.active)
            .unwrap_or_else(|| {
                self.ripples
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, r)| r.level)
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
        self.ripples[slot] = Ripple { active: true, centre, radius: 0, speed, colour, level: 255 * FP };
    }

    fn rand(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }
}

/// Where a pad sits on the SMK-25 II (measured): two 2×4 blocks, each
/// numbered bottom row first. Left block 36–39 / 40–43, right block
/// 44–47 / 48–51. Returns (top row?, column 0..7 from the left).
fn pad_layout(note: u8) -> (bool, u8) {
    let i = note.saturating_sub(36) % 16;
    (i % 8 >= 4, (i / 8) * 4 + i % 4)
}

/// Keys: 4 octaves from C2 (36) span the strip, wrapping beyond that.
fn note_pos(note: u8) -> i32 {
    let n = (note as i32 - 36).rem_euclid(48);
    n * (N - 1) * FP / 47
}

/// Velocity to brightness, with a floor so soft notes are still visible
/// (the strip shows nothing below ~8/255).
fn vel_level(vel: u8) -> u8 {
    40 + (vel as u16 * 215 / 127) as u8
}

/// Additive blend of `c` at brightness `lvl` (0..=255) into an accumulator.
fn add(a: &mut [u16; 3], c: Rgb, lvl: u16) {
    let lvl = lvl.min(255);
    a[0] = a[0].saturating_add(c.r as u16 * lvl / 255);
    a[1] = a[1].saturating_add(c.g as u16 * lvl / 255);
    a[2] = a[2].saturating_add(c.b as u16 * lvl / 255);
}
