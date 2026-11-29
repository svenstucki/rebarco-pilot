//! ReBarco MIDI firmware for the ESP32-C6 Barco strip controller.
//!
//! Current state: plays sample animations on the strip. The rotary switch
//! picks the animation at boot, and the button (GPIO9) cycles through them.
//! BLE MIDI comes later.

#![no_std]
#![no_main]

mod animation;
mod barco;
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
use status_led::StatusLed;

esp_bootloader_esp_idf::esp_app_desc!();

/// Frame period. A frame is ~6.8 ms on the wire, so 20 ms gives 50 fps.
const FRAME: Duration = Duration::from_millis(20);

#[esp_rtos::main]
async fn main(_spawner: Spawner) -> ! {
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));
    esp_alloc::heap_allocator!(size: 32 * 1024);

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

    // --- Animation loop ----------------------------------------------------
    let mut anim = Animation::from_index(mode);
    info!("Animation: {}", anim);
    status.set(anim.status_colour());

    let mut frame = [Rgb::BLACK; LEDS];
    let mut ticker = Ticker::every(FRAME);
    let mut tick: u32 = 0;
    let mut was_pressed = false;

    loop {
        // Edge-detect the button once per frame; 20 ms polling debounces it.
        let pressed = button.is_low();
        if pressed && !was_pressed {
            anim = anim.next();
            tick = 0; // start each animation from its beginning
            info!("Animation: {}", anim);
            status.set(anim.status_colour());
        }
        was_pressed = pressed;

        anim.render(tick, &mut frame);
        if let Err(e) = strip.send(&frame).await {
            warn!("RS485 send failed: {}", e);
        }

        tick = tick.wrapping_add(1);
        ticker.next().await;
    }
}
