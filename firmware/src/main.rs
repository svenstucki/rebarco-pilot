//! ReBarco MIDI firmware for the ESP32-C6 Barco strip controller.
//!
//! Modes, cycled with the button (GPIO9); the rotary switch picks the one
//! at boot (0 = MIDI, 1.. = demos):
//!
//! - **MIDI**: connects to a BLE-MIDI keyboard and turns its input into
//!   light. The strip shows the link state while not connected.
//! - **Demos**: the stand-alone sample animations.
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

use defmt::{info, warn};
use defmt_rtt as _;
use embassy_executor::Spawner;
use embassy_time::{Duration, Ticker};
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
}

impl Mode {
    fn from_switch(pos: usize) -> Self {
        match pos {
            0 => Mode::Midi,
            n => Mode::Demo(Animation::from_index(n - 1)),
        }
    }

    fn next(self) -> Self {
        match self {
            Mode::Midi => Mode::Demo(Animation::ALL[0]),
            Mode::Demo(a) if a == *Animation::ALL.last().unwrap() => Mode::Midi,
            Mode::Demo(a) => Mode::Demo(a.next()),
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

    info!("ReBarco MIDI starting");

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

    // --- BLE MIDI ----------------------------------------------------------
    spawner.spawn(ble::ble_task(p.BT).unwrap());

    // --- Main loop ---------------------------------------------------------
    let mut mode = Mode::from_switch(mode);
    info!("Mode: {}", mode);

    let mut show = Show::new();
    let mut frame = [Rgb::BLACK; LEDS];
    let mut ticker = Ticker::every(FRAME);
    let mut tick: u32 = 0;
    let mut was_pressed = false;

    loop {
        // Edge-detect the button once per frame; 20 ms polling debounces it.
        let pressed = button.is_low();
        if pressed && !was_pressed {
            mode = mode.next();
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
        }
        if let Err(e) = strip.send(&frame).await {
            warn!("RS485 send failed: {}", e);
        }

        tick = tick.wrapping_add(1);
        ticker.next().await;
    }
}
