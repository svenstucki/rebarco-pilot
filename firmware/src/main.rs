//! ReBarco Pilot firmware for the ESP32-C6 Barco strip controller.
//!
//! Modes, cycled with the button (GPIO9); the rotary switch picks the one
//! at boot (0 = MIDI, 1.. = demos):
//!
//! - **MIDI**: connects to a BLE-MIDI keyboard and turns its input into
//!   light. The strip shows the link state while not connected.
//! - **Demos**: the stand-alone sample animations.
//! - **Web**: the strip is a BLE GATT server for the web page in `web/`:
//!   scenes with parameters, or raw pixels streamed from the browser.
//!
//! BLE keeps running in the background in every mode.

#![no_std]
#![no_main]

mod animation;
mod barco;
mod ble;
mod midi;
mod show;
mod status_led;
mod web;

use defmt::{info, warn};
use defmt_rtt as _;
use embassy_executor::Spawner;
use embassy_futures::select::select;
use embassy_time::{Duration, Instant, Ticker};
use esp_backtrace as _;
use esp_hal::{
    clock::CpuClock,
    gpio::{AnyPin, DriveMode, Input, InputConfig, Level, Output, OutputConfig, Pull},
    ledc::{
        LSGlobalClkSource, Ledc, LowSpeed,
        channel::{self, ChannelIFace},
        timer::{self, TimerIFace},
    },
    time::Rate,
    timer::timg::TimerGroup,
    uart::UartTx,
};

use animation::Animation;
use barco::{Barco, LEDS, Rgb};
use show::Show;
use status_led::StatusLed;

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
enum Mode {
    Midi,
    Demo(Animation),
    Web,
}

impl Mode {
    /// Button order; the rotary switch position indexes it (wrapping).
    const ALL: [Mode; 5] = [
        Mode::Midi,
        Mode::Demo(Animation::Rainbow),
        Mode::Demo(Animation::Comet),
        Mode::Demo(Animation::Breathe),
        Mode::Web,
    ];

    fn from_switch(pos: usize) -> Self {
        Self::ALL[pos % Self::ALL.len()]
    }

    fn next(self) -> Self {
        let i = Self::ALL.iter().position(|m| *m == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    fn ble_role(self) -> ble::Role {
        match self {
            Mode::Web => ble::Role::Peripheral,
            _ => ble::Role::Central,
        }
    }
}

esp_bootloader_esp_idf::esp_app_desc!();

/// Frame period. A frame is ~6.8 ms on the wire, so 20 ms gives 50 fps.
const FRAME: Duration = Duration::from_millis(20);

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));
    esp_alloc::heap_allocator!(size: 72 * 1024); // the BLE stack needs most of it

    let timg0 = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timg0.timer0, p.FROM_CPU_INTR0);

    info!("ReBarco Pilot starting");

    // --- Status LED (LEDC PWM, active-low) ---------------------------------
    let mut ledc = Ledc::new(p.LEDC);
    ledc.set_global_slow_clock(LSGlobalClkSource::APBClk);
    let mut led_timer = ledc.timer::<LowSpeed>(timer::Number::Timer0);
    led_timer
        .configure(timer::config::Config {
            duty: timer::config::Duty::Duty8Bit,
            clock_source: timer::LSClockSource::APBClk,
            frequency: Rate::from_khz(4),
        })
        .unwrap();
    let ch = |n, pin: AnyPin<'static>| {
        let mut c = ledc.channel(n, pin);
        c.configure(channel::config::Config {
            timer: &led_timer,
            duty_pct: 100, // 100 % high = off (active-low)
            drive_mode: DriveMode::PushPull,
        })
        .unwrap();
        c
    };
    let status = StatusLed {
        r: ch(channel::Number::Channel0, p.GPIO23.into()),
        g: ch(channel::Number::Channel1, p.GPIO22.into()),
        b: ch(channel::Number::Channel2, p.GPIO21.into()),
    };
    status.set(Rgb::new(60, 30, 0)); // orange: booting

    // --- Mode switch and button --------------------------------------------
    // The rotary switch has external pull-ups and pulls to GND when active.
    let sel = InputConfig::default().with_pull(Pull::None);
    let rotary = [
        Input::new(p.GPIO0, sel),
        Input::new(p.GPIO1, sel),
        Input::new(p.GPIO2, sel),
        Input::new(p.GPIO3, sel),
    ];
    let mode = rotary
        .iter()
        .enumerate()
        .fold(0usize, |m, (i, pin)| m | ((pin.is_low() as usize) << i));
    info!("Rotary switch position: {:#x}", mode);

    let button = Input::new(p.GPIO9, InputConfig::default().with_pull(Pull::Up));

    // --- Barco strip over RS485 (UART1) ------------------------------------
    // TX = GPIO18, DE = GPIO20. RX (GPIO19) is not used: the strip never answers.
    let tx = UartTx::new(p.UART1, Barco::uart_config())
        .unwrap()
        .with_tx(p.GPIO18)
        .into_async();
    let de = Output::new(p.GPIO20, Level::Low, OutputConfig::default());
    let mut strip = Barco::new(tx, de);

    // --- Main loop ---------------------------------------------------------
    let mut mode = Mode::from_switch(mode);
    info!("Mode: {}", mode);

    // --- BLE ---------------------------------------------------------------
    ble::set_role(mode.ble_role());
    spawner.spawn(ble::ble_task(p.BT).unwrap());

    let mut show = Show::new();
    let mut frame = [Rgb::BLACK; LEDS];
    let mut ticker = Ticker::every(FRAME);
    let mut tick: u32 = 0;
    let mut was_pressed = false;
    let mut last_press = Instant::now();
    let mut scene_clock = web::SceneClock::default();

    loop {
        // Edge-detect the button once per frame; 20 ms polling debounces it.
        // In web streaming the loop runs faster than 50 fps, so also
        // ignore presses within 200 ms of the last one.
        let pressed = button.is_low();
        if pressed && !was_pressed && last_press.elapsed() > Duration::from_millis(200) {
            last_press = Instant::now();
            mode = mode.next();
            ble::set_role(mode.ble_role());
            tick = 0; // start each animation from its beginning
            info!("Mode: {}", mode);
        }
        was_pressed = pressed;

        // Always drain MIDI events so the queue never backs up.
        show.set_link(ble::link());
        while let Ok(ev) = ble::EVENTS.try_receive() {
            if mode == Mode::Midi {
                show.handle(ev);
            }
        }

        match mode {
            Mode::Midi => {
                show.render(&mut frame);
                status.set(show.status_colour());
            }
            Mode::Demo(anim) => {
                anim.render(tick, &mut frame);
                status.set(anim.status_colour());
            }
            Mode::Web => {
                status.set(web::status_colour(ble::link()));
                if !web::streaming() {
                    web::render_scene(&mut scene_clock, &mut frame);
                } else if !web::take_frame(&mut frame) {
                    // No new streamed frame: the strip keeps the last one.
                    ticker_or_frame(&mut ticker, mode).await;
                    continue;
                }
            }
        }
        if let Err(e) = strip.send(&frame).await {
            warn!("RS485 send failed: {}", e);
        }

        tick = tick.wrapping_add(1);
        ticker_or_frame(&mut ticker, mode).await;
    }
}

/// Wait for the next frame tick, or in web streaming for a new frame,
/// whichever comes first.
async fn ticker_or_frame(ticker: &mut Ticker, mode: Mode) {
    if mode == Mode::Web && web::streaming() {
        select(ticker.next(), web::FRAME_READY.wait()).await;
    } else {
        ticker.next().await;
    }
}
