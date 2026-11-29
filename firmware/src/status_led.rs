//! The RGB status LED on the controller board (GPIO23 = R, 22 = G, 21 = B).
//!
//! The LED is wired active-low (common anode): a low pin lights the colour,
//! so the duty cycle is inverted here.

use esp_hal::ledc::{
    LowSpeed,
    channel::{Channel, ChannelHW},
};

use crate::barco::Rgb;

pub struct StatusLed<'a> {
    pub r: Channel<'a, LowSpeed>,
    pub g: Channel<'a, LowSpeed>,
    pub b: Channel<'a, LowSpeed>,
}

impl StatusLed<'_> {
    /// The LEDC timer runs with 8-bit resolution, so duty is 0..=255.
    pub fn set(&self, c: Rgb) {
        self.r.set_duty_hw(255 - c.r as u32);
        self.g.set_duty_hw(255 - c.g as u32);
        self.b.set_duty_hw(255 - c.b as u32);
    }
}
