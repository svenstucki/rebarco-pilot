//! Web mode: the strip is a BLE GATT server that a Web Bluetooth page
//! (`web/index.html`) connects to.
//!
//! Service `52eb0001-7a6f-4b1c-9c3e-6e4152434f00`, advertised as "ReBarco":
//!
//! | Characteristic | UUID prefix | Access | Content |
//! |---|---|---|---|
//! | control | `52eb0002` | read, write | `[scene, r, g, b, brightness, speed]` |
//! | pixels  | `52eb0003` | write, write without response | `[seq, start, r, g, b, r, g, b, ...]` |
//! | stats   | `52eb0004` | read, notify, write (any write resets) | 5 × u32 LE, see [`Stats`] |
//! | link    | `52eb0005` | read, notify | negotiated link parameters, see [`LinkInfo`] |
//!
//! Scenes: 0 off, 1 solid colour, 2 pulse (colour breathing), 3 rainbow.
//! Speed is 16 = normal (0..255 = 0..16×).
//!
//! Raw stream: a frame is sent as chunks; each chunk carries the frame's
//! sequence number and its first pixel index. A frame is shown once the
//! chunk reaching pixel 111 arrives. Writing pixels switches to streaming;
//! writing control switches back to the scene.

use core::cell::RefCell;

use defmt::{info, warn};
use embassy_futures::select::{Either, select};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time::{Duration, Instant, Ticker};
use trouble_host::prelude::*;

use crate::animation::{Animation, gamma};
use crate::barco::{Frame, LEDS, Rgb};
use crate::ble::{Ctrl, Link, set_link};

/// Service UUID, little-endian, for the advertisement.
const SERVICE_LE: [u8; 16] = [
    0x00, 0x4f, 0x43, 0x52, 0x41, 0x6e, 0x3e, 0x9c, 0x1c, 0x4b, 0x6f, 0x7a, 0x01, 0x00, 0xeb, 0x52,
];

const CTRL_LEN: usize = 6;
/// Largest pixel chunk: fits a 251-byte ATT MTU.
const CHUNK_MAX: usize = 244;
const STATS_LEN: usize = 20;
const LINK_LEN: usize = 14;

const DEFAULT_CTRL: [u8; CTRL_LEN] = [3, 255, 80, 0, 160, 16];

#[gatt_server(connections_max = 1)]
pub struct Server {
    pub strip: StripService,
}

#[gatt_service(uuid = "52eb0001-7a6f-4b1c-9c3e-6e4152434f00")]
pub struct StripService {
    #[characteristic(uuid = "52eb0002-7a6f-4b1c-9c3e-6e4152434f00", read, write, value = DEFAULT_CTRL)]
    pub control: [u8; CTRL_LEN],
    #[characteristic(uuid = "52eb0003-7a6f-4b1c-9c3e-6e4152434f00", write, write_without_response, value = [0; CHUNK_MAX])]
    pub pixels: [u8; CHUNK_MAX],
    #[characteristic(uuid = "52eb0004-7a6f-4b1c-9c3e-6e4152434f00", read, write, notify)]
    pub stats: [u8; STATS_LEN],
    #[characteristic(uuid = "52eb0005-7a6f-4b1c-9c3e-6e4152434f00", read, notify, value = [0; LINK_LEN])]
    pub link: [u8; LINK_LEN],
}

/// The connection as negotiated with the browser. Web Bluetooth can't see
/// these, so the strip reports them.
#[derive(Clone, Copy, PartialEq, Eq, Default, defmt::Format)]
struct LinkInfo {
    interval_us: u32,
    latency: u16,
    timeout_ms: u16,
    att_mtu: u16,
    tx_phy: u8,
    rx_phy: u8,
    /// Link-layer payload per packet (27 by default, up to 251).
    max_tx_octets: u16,
}

impl LinkInfo {
    fn bytes(&self) -> [u8; LINK_LEN] {
        let mut b = [0u8; LINK_LEN];
        b[0..4].copy_from_slice(&self.interval_us.to_le_bytes());
        b[4..6].copy_from_slice(&self.latency.to_le_bytes());
        b[6..8].copy_from_slice(&self.timeout_ms.to_le_bytes());
        b[8..10].copy_from_slice(&self.att_mtu.to_le_bytes());
        b[10] = self.tx_phy;
        b[11] = self.rx_phy;
        b[12..14].copy_from_slice(&self.max_tx_octets.to_le_bytes());
        b
    }
}

/// Stream counters, reported to the page.
#[derive(Clone, Copy, Default)]
struct Stats {
    /// Complete frames received.
    received: u32,
    /// Frames missing between received ones (sequence-number gaps).
    gaps: u32,
    /// Frames sent to the strip.
    shown: u32,
    /// Complete frames replaced by a newer one before the strip got them.
    overwritten: u32,
    /// Chunks that didn't fit the frame being assembled.
    stray: u32,
}

impl Stats {
    fn bytes(&self) -> [u8; STATS_LEN] {
        let mut b = [0u8; STATS_LEN];
        for (i, v) in [self.received, self.gaps, self.shown, self.overwritten, self.stray]
            .into_iter()
            .enumerate()
        {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
}

struct Shared {
    control: [u8; CTRL_LEN],
    streaming: bool,
    back: Frame,
    back_seq: u8,
    filled: usize,
    front: Frame,
    fresh: bool,
    last_seq: Option<u8>,
    stats: Stats,
}

static SHARED: Mutex<CriticalSectionRawMutex, RefCell<Shared>> = Mutex::new(RefCell::new(Shared {
    control: DEFAULT_CTRL,
    streaming: false,
    back: [Rgb::BLACK; LEDS],
    back_seq: 0,
    filled: 0,
    front: [Rgb::BLACK; LEDS],
    fresh: false,
    last_seq: None,
    stats: Stats { received: 0, gaps: 0, shown: 0, overwritten: 0, stray: 0 },
}));

/// Signalled when a complete streamed frame is ready.
pub static FRAME_READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();

fn with<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    SHARED.lock(|s| f(&mut s.borrow_mut()))
}

/// True while the page streams raw pixels.
pub fn streaming() -> bool {
    with(|s| s.streaming)
}

/// Copy the newest streamed frame into `out`. False if there is none.
pub fn take_frame(out: &mut Frame) -> bool {
    with(|s| {
        if !s.fresh {
            return false;
        }
        s.fresh = false;
        s.stats.shown += 1;
        *out = s.front;
        true
    })
}

fn on_control(data: &[u8]) {
    with(|s| {
        let n = data.len().min(CTRL_LEN);
        s.control[..n].copy_from_slice(&data[..n]);
        s.streaming = false;
    });
}

fn on_pixels(data: &[u8]) {
    let [seq, start, rgb @ ..] = data else { return };
    let start = *start as usize;
    let complete = with(|s| {
        s.streaming = true;
        if start == 0 {
            if let Some(last) = s.last_seq {
                s.stats.gaps += seq.wrapping_sub(last).wrapping_sub(1) as u32;
            }
            s.last_seq = Some(*seq);
            s.back_seq = *seq;
            s.filled = 0;
        } else if *seq != s.back_seq || start != s.filled {
            s.stats.stray += 1;
            return false;
        }
        for (px, c) in s.back[start.min(LEDS)..].iter_mut().zip(rgb.as_chunks::<3>().0) {
            *px = Rgb::new(c[0], c[1], c[2]);
            s.filled += 1;
        }
        if s.filled < LEDS {
            return false;
        }
        if s.fresh {
            s.stats.overwritten += 1;
        }
        s.front = s.back;
        s.fresh = true;
        s.stats.received += 1;
        true
    });
    if complete {
        FRAME_READY.signal(());
    }
}

fn reset_stats() {
    with(|s| {
        s.stats = Stats::default();
        s.last_seq = None;
    });
}

/// Scene time base: advances by `speed` / 16 frames per frame.
#[derive(Default)]
pub struct SceneClock(u32);

/// Render the scene picked on the page.
pub fn render_scene(clock: &mut SceneClock, out: &mut Frame) {
    let [scene, r, g, b, brightness, speed] = with(|s| s.control);
    clock.0 = clock.0.wrapping_add(speed as u32);
    let t = clock.0 / 16;
    let colour = Rgb::new(r, g, b);
    match scene {
        1 => out.fill(colour),
        2 => {
            // 4 s breath with a floor so it never goes fully dark.
            let p = t % 200;
            let tri = if p < 100 { p } else { 200 - p };
            out.fill(colour.scale(gamma((20 + tri * 235 / 100) as u8)));
        }
        3 => Animation::Rainbow.render(t, out),
        _ => out.fill(Rgb::BLACK),
    }
    if brightness < 255 {
        for px in out.iter_mut() {
            *px = px.scale(brightness);
        }
    }
}

/// Status LED colour in web mode: green, blinking (1 Hz) while waiting
/// for the browser, steady once connected.
pub fn status_colour(link: Link) -> Rgb {
    match link {
        Link::Connected => Rgb::new(0, 80, 0),
        _ if Instant::now().as_millis() % 1000 < 500 => Rgb::new(0, 80, 0),
        _ => Rgb::BLACK,
    }
}

/// Advertise, accept one browser at a time and serve it. Runs until the
/// mode changes (the caller drops this future).
pub async fn peripheral_loop(stack: &Stack<'_, Ctrl, DefaultPacketPool>, server: &Server<'_>) {
    let mut peripheral = stack.peripheral();
    let mut adv = [0u8; 31];
    let adv_len = AdStructure::encode_slice(
        &[
            AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
            AdStructure::CompleteServiceUuids128(&[SERVICE_LE]),
        ],
        &mut adv,
    )
    .unwrap_or(0);
    let mut scan = [0u8; 31];
    let scan_len = AdStructure::encode_slice(&[AdStructure::CompleteLocalName(b"ReBarco")], &mut scan).unwrap_or(0);

    loop {
        set_link(Link::Scanning);
        let params = AdvertisementParameters {
            interval_min: Duration::from_millis(100),
            interval_max: Duration::from_millis(150),
            ..Default::default()
        };
        let advertiser = match peripheral
            .advertise(
                &params,
                Advertisement::ConnectableScannableUndirected {
                    adv_data: &adv[..adv_len],
                    scan_data: &scan[..scan_len],
                },
            )
            .await
        {
            Ok(a) => a,
            Err(e) => {
                warn!("advertise failed: {}", defmt::Debug2Format(&e));
                embassy_time::Timer::after_secs(1).await;
                continue;
            }
        };
        let conn = match advertiser.accept().await {
            Ok(c) => c,
            Err(e) => {
                warn!("accept failed: {}", e);
                continue;
            }
        };
        let conn = match conn.with_attribute_server(server) {
            Ok(c) => c,
            Err(e) => {
                warn!("attribute server failed: {}", e);
                continue;
            }
        };
        info!("browser connected: {}", conn.raw().peer_address());
        set_link(Link::Connected);
        tune_link(stack, conn.raw()).await;
        serve(stack, &conn, server).await;
        info!("browser disconnected");
        with(|s| s.streaming = false);
    }
}

/// Ask for a short connection interval and long packets, for streaming.
async fn tune_link(stack: &Stack<'_, Ctrl, DefaultPacketPool>, conn: &Connection<'_, DefaultPacketPool>) {
    if let Err(e) = conn.set_phy(stack, PhyKind::Le2M).await {
        warn!("2M PHY request failed: {}", defmt::Debug2Format(&e));
    }
    if let Err(e) = conn.update_data_length(stack, 251, 2120).await {
        warn!("data length update failed: {}", defmt::Debug2Format(&e));
    }
    let params = RequestedConnParams {
        min_connection_interval: Duration::from_micros(7500),
        max_connection_interval: Duration::from_millis(15),
        max_latency: 0,
        supervision_timeout: Duration::from_secs(4),
        ..Default::default()
    };
    if let Err(e) = conn.update_connection_params(stack, &params).await {
        warn!("connection parameter update failed: {}", defmt::Debug2Format(&e));
    }
}

async fn serve(
    stack: &Stack<'_, Ctrl, DefaultPacketPool>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    server: &Server<'_>,
) {
    let strip = &server.strip;
    let raw = conn.raw();
    let p = raw.params();
    let (tx_phy, rx_phy) = raw.read_phy(stack).await.unwrap_or((PhyKind::Le1M, PhyKind::Le1M));
    let mut link = LinkInfo {
        interval_us: p.conn_interval.as_micros() as u32,
        latency: p.peripheral_latency,
        timeout_ms: p.supervision_timeout.as_millis() as u16,
        att_mtu: raw.att_mtu(),
        tx_phy: tx_phy as u8,
        rx_phy: rx_phy as u8,
        max_tx_octets: 27,
    };
    let mut reported = LinkInfo::default();
    let mut report = Ticker::every(Duration::from_millis(500));
    loop {
        match select(conn.next(), report.next()).await {
            Either::First(GattConnectionEvent::Disconnected { reason }) => {
                info!("disconnect reason: {}", defmt::Debug2Format(&reason));
                return;
            }
            Either::First(GattConnectionEvent::Gatt { event }) => {
                if let GattEvent::Write(w) = &event {
                    let h = w.handle();
                    if h == strip.pixels.handle {
                        w.with_data(|_, d| on_pixels(d));
                    } else if h == strip.control.handle {
                        w.with_data(|_, d| on_control(d));
                    } else if h == strip.stats.handle {
                        reset_stats();
                    }
                }
                match event.accept() {
                    Ok(reply) => reply.send().await,
                    Err(e) => warn!("GATT reply failed: {}", e),
                }
            }
            Either::First(GattConnectionEvent::ConnectionParamsUpdated {
                conn_interval,
                peripheral_latency,
                supervision_timeout,
            }) => {
                link.interval_us = conn_interval.as_micros() as u32;
                link.latency = peripheral_latency;
                link.timeout_ms = supervision_timeout.as_millis() as u16;
            }
            Either::First(GattConnectionEvent::PhyUpdated { tx_phy, rx_phy }) => {
                link.tx_phy = tx_phy as u8;
                link.rx_phy = rx_phy as u8;
            }
            Either::First(GattConnectionEvent::DataLengthUpdated { max_tx_octets, .. }) => {
                link.max_tx_octets = max_tx_octets;
            }
            Either::First(GattConnectionEvent::RequestConnectionParams(req)) => {
                if let Err(e) = req.accept(None, stack).await {
                    warn!("accepting connection parameters failed: {}", defmt::Debug2Format(&e));
                }
            }
            Either::First(_) => {}
            Either::Second(()) => {
                let bytes = with(|s| s.stats.bytes());
                let _ = strip.stats.notify(conn, &bytes, true).await;
                link.att_mtu = raw.att_mtu();
                if link != reported {
                    info!("link: {}", link);
                    reported = link;
                    let _ = strip.link.notify(conn, &link.bytes(), true).await;
                }
            }
        }
    }
}
