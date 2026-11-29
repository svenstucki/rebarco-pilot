//! BLE, in one of two roles:
//!
//! - **Central** (MIDI and demo modes): finds a BLE-MIDI keyboard, connects,
//!   subscribes to the MIDI characteristic and forwards decoded events. After
//!   a disconnect (or any failure) it goes back to scanning.
//! - **Peripheral** (web mode): a GATT server for the web page, see
//!   [`crate::web`].
//!
//! The current link state is published via [`link`]; MIDI events go to
//! [`EVENTS`]. [`set_role`] switches roles; the running one is dropped.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

use bt_hci::param::LeAdvReportsIter;
use defmt::{info, warn};
use embassy_futures::select::select;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal};
use embassy_time::{Duration, Timer, with_timeout};
use esp_hal::peripherals::BT;
use esp_radio::ble::controller::BleConnector;
use trouble_host::prelude::*;

use crate::midi::{BleMidiParser, MidiEvent};
use crate::web;

/// BLE-MIDI service 03B80E5A-EDE8-4B33-A751-6CE34EC4C700, little-endian.
const MIDI_SERVICE: [u8; 16] = [
    0x00, 0xC7, 0xC4, 0x4E, 0xE3, 0x6C, 0x51, 0xA7, 0x33, 0x4B, 0xE8, 0xED, 0x5A, 0x0E, 0xB8, 0x03,
];
/// BLE-MIDI I/O characteristic 7772E5DB-3868-4112-A1A9-F2669D106BF3, little-endian.
const MIDI_IO: [u8; 16] = [
    0xF3, 0x6B, 0x10, 0x9D, 0x66, 0xF2, 0xA9, 0xA1, 0x12, 0x41, 0x68, 0x38, 0xDB, 0xE5, 0x72, 0x77,
];

/// Our static random address (two top bits set, as required).
const OWN_ADDRESS: [u8; 6] = [0x4D, 0x49, 0x44, 0x49, 0x42, 0xC5];

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Link {
    /// Radio starting up.
    Starting = 0,
    /// Looking for a MIDI keyboard.
    Scanning = 1,
    /// Found one, connecting and discovering services.
    Connecting = 2,
    /// Subscribed, MIDI events flowing.
    Connected = 3,
    /// Connection dropped or failed. Back to scanning shortly.
    Lost = 4,
}

impl Link {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Link::Scanning,
            2 => Link::Connecting,
            3 => Link::Connected,
            4 => Link::Lost,
            _ => Link::Starting,
        }
    }
}

/// Keyboard battery level in percent, or 255 if unknown.
static BATTERY: AtomicU8 = AtomicU8::new(255);

/// Battery level of the connected keyboard, if it could be read.
pub fn battery() -> Option<u8> {
    match BATTERY.load(Relaxed) {
        255 => None,
        v => Some(v.min(100)),
    }
}

static LINK_STATE: AtomicU8 = AtomicU8::new(Link::Starting as u8);

pub fn link() -> Link {
    Link::from_u8(LINK_STATE.load(Relaxed))
}

pub(crate) fn set_link(l: Link) {
    if LINK_STATE.swap(l as u8, Relaxed) != l as u8 {
        info!("BLE link: {}", l);
    }
}

/// Decoded MIDI events from the keyboard. Dropped if the queue is full.
pub static EVENTS: Channel<CriticalSectionRawMutex, MidiEvent, 64> = Channel::new();

/// Address of a MIDI device seen while scanning.
static FOUND: Signal<CriticalSectionRawMutex, Address> = Signal::new();
static SCANNING: AtomicBool = AtomicBool::new(false);

const CONNECTIONS_MAX: usize = 1;
const L2CAP_CHANNELS_MAX: usize = 2; // signalling + ATT

pub(crate) type Ctrl = ExternalController<BleConnector<'static>, 20>;

#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Role {
    Central = 0,
    Peripheral = 1,
}

static ROLE: AtomicU8 = AtomicU8::new(Role::Central as u8);
static ROLE_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Pick the BLE role. Takes effect immediately; any connection in the old
/// role is dropped.
pub fn set_role(r: Role) {
    if ROLE.swap(r as u8, Relaxed) != r as u8 {
        ROLE_CHANGED.signal(());
    }
}

fn role() -> Role {
    if ROLE.load(Relaxed) == Role::Peripheral as u8 { Role::Peripheral } else { Role::Central }
}

#[embassy_executor::task]
pub async fn ble_task(bt: BT<'static>) {
    let connector = match BleConnector::new(bt, Default::default()) {
        Ok(c) => c,
        Err(e) => {
            warn!("BLE init failed: {}", e);
            set_link(Link::Lost);
            return;
        }
    };
    let controller: Ctrl = ExternalController::new(connector);

    let mut resources: HostResources<Ctrl, DefaultPacketPool, CONNECTIONS_MAX, L2CAP_CHANNELS_MAX> =
        HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(Address::random(OWN_ADDRESS))
        .build();
    let mut runner = stack.runner();
    let server = match web::Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: "ReBarco",
        appearance: &appearance::light_fixtures::GENERIC_LIGHT_FIXTURES,
    })) {
        Ok(s) => s,
        Err(e) => {
            warn!("GATT server init failed: {}", e);
            set_link(Link::Lost);
            return;
        }
    };

    let roles = async {
        loop {
            ROLE_CHANGED.reset();
            let r = role();
            info!("BLE role: {}", r);
            match r {
                Role::Central => {
                    let _ = select(central_loop(&stack, stack.central()), ROLE_CHANGED.wait()).await;
                    SCANNING.store(false, Relaxed);
                }
                Role::Peripheral => {
                    let _ = select(web::peripheral_loop(&stack, &server), ROLE_CHANGED.wait()).await;
                }
            }
            // Let the controller settle after dropping the old role.
            Timer::after(Duration::from_millis(200)).await;
        }
    };
    let _ = select(runner.run_with_handler(&AdvFilter), roles).await;
    warn!("BLE host stopped");
    set_link(Link::Lost);
}

async fn central_loop<'a, 's>(
    stack: &'a Stack<'s, Ctrl, DefaultPacketPool>,
    mut central: Central<'a, Ctrl, DefaultPacketPool>,
) {
    loop {
        // --- Scan until a MIDI device shows up -------------------------------
        set_link(Link::Scanning);
        FOUND.reset();
        let target = {
            let mut scanner = Scanner::new(central);
            let cfg = ScanConfig {
                active: true,
                interval: Duration::from_millis(100),
                window: Duration::from_millis(50),
                ..Default::default()
            };
            let found = match scanner.scan(&cfg).await {
                Ok(_session) => {
                    SCANNING.store(true, Relaxed);
                    let a = FOUND.wait().await;
                    SCANNING.store(false, Relaxed);
                    Some(a)
                }
                Err(e) => {
                    warn!("scan failed: {}", defmt::Debug2Format(&e));
                    None
                }
            };
            central = scanner.into_inner();
            found
        };
        let Some(target) = target else {
            Timer::after(Duration::from_secs(1)).await;
            continue;
        };

        // --- Connect ---------------------------------------------------------
        set_link(Link::Connecting);
        info!("connecting to {}", target.addr);
        let cfg = ConnectConfig {
            connect_params: Default::default(),
            scan_config: ScanConfig {
                filter_accept_list: &[target],
                ..Default::default()
            },
        };
        let conn = match with_timeout(Duration::from_secs(10), central.connect(&cfg)).await {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                warn!("connect failed: {}", defmt::Debug2Format(&e));
                lost().await;
                continue;
            }
            Err(_) => {
                warn!("connect timed out");
                lost().await;
                continue;
            }
        };

        match GattClient::<Ctrl, DefaultPacketPool, 10>::new(stack, &conn).await {
            Ok(client) => {
                let _ = select(client.task(), midi_session(&client)).await;
            }
            Err(e) => warn!("GATT client failed: {}", defmt::Debug2Format(&e)),
        }
        drop(conn);
        info!("disconnected");
        lost().await;
    }
}

/// Discover the MIDI characteristic, subscribe, and forward events until the
/// link drops.
async fn midi_session(client: &GattClient<'_, Ctrl, DefaultPacketPool, 10>) {
    log_device_name(client).await;
    read_battery(client).await;

    let services = match client.services_by_uuid(&Uuid::new_long(MIDI_SERVICE)).await {
        Ok(s) => s,
        Err(e) => {
            warn!("service discovery failed: {}", defmt::Debug2Format(&e));
            return;
        }
    };
    let Some(service) = services.first() else {
        warn!("device has no BLE-MIDI service");
        return;
    };
    let ch: Characteristic<[u8]> = match client
        .characteristic_by_uuid(service, &Uuid::new_long(MIDI_IO))
        .await
    {
        Ok(c) => c,
        Err(e) => {
            warn!("MIDI characteristic not found: {}", defmt::Debug2Format(&e));
            return;
        }
    };
    let mut listener = match client.subscribe(&ch, false).await {
        Ok(l) => l,
        Err(e) => {
            warn!("subscribe failed: {}", defmt::Debug2Format(&e));
            return;
        }
    };

    set_link(Link::Connected);
    let receive = async {
        let mut parser = BleMidiParser::new();
        loop {
            let n = listener.next().await;
            parser.feed(n.as_ref(), |ev| {
                info!("midi {}", ev);
                let _ = EVENTS.try_send(ev);
            });
        }
    };
    receive.await;
}

/// Read the standard Battery Level (service 0x180F, characteristic 0x2A19).
async fn read_battery(client: &GattClient<'_, Ctrl, DefaultPacketPool, 10>) {
    BATTERY.store(255, Relaxed);
    let Ok(services) = client.services_by_uuid(&Uuid::new_short(0x180F)).await else {
        return;
    };
    let Some(svc) = services.first() else {
        warn!("no battery service");
        return;
    };
    let Ok(ch) = client
        .characteristic_by_uuid::<[u8]>(svc, &Uuid::new_short(0x2A19))
        .await
    else {
        warn!("no battery level characteristic");
        return;
    };
    let mut buf = [0u8; 1];
    match client.read_characteristic(&ch, &mut buf).await {
        Ok(1) => {
            info!("keyboard battery: {}%", buf[0]);
            BATTERY.store(buf[0], Relaxed);
        }
        Ok(n) => warn!("battery read returned {} bytes", n),
        Err(e) => warn!("battery read failed: {}", defmt::Debug2Format(&e)),
    }
}

/// Read the GAP Device Name (service 0x1800, characteristic 0x2A00). Read-only.
async fn log_device_name(client: &GattClient<'_, Ctrl, DefaultPacketPool, 10>) {
    let Ok(services) = client.services_by_uuid(&Uuid::new_short(0x1800)).await else {
        warn!("no GAP service");
        return;
    };
    let Some(gap) = services.first() else {
        warn!("no GAP service");
        return;
    };
    let Ok(ch) = client
        .characteristic_by_uuid::<[u8]>(gap, &Uuid::new_short(0x2A00))
        .await
    else {
        warn!("no Device Name characteristic");
        return;
    };
    let mut buf = [0u8; 64];
    match client.read_characteristic(&ch, &mut buf).await {
        Ok(n) => info!("device name (GATT): {=[u8]:a}", &buf[..n]),
        Err(e) => warn!("device name read failed: {}", defmt::Debug2Format(&e)),
    }
}

async fn lost() {
    set_link(Link::Lost);
    // Give the "lost" animation time to play before scanning again.
    Timer::after(Duration::from_millis(2500)).await;
}

/// Watches advertising reports for something that looks like a MIDI device:
/// it advertises the BLE-MIDI service, or its name says MIDI / SMK.
struct AdvFilter;

impl EventHandler for AdvFilter {
    fn on_adv_reports(&self, mut it: LeAdvReportsIter<'_>) {
        if !SCANNING.load(Relaxed) {
            return;
        }
        while let Some(Ok(report)) = it.next() {
            if is_midi_device(report.data) {
                info!(
                    "found MIDI device {} (rssi {}), advertised name: {=[u8]:a}",
                    report.addr,
                    report.rssi,
                    adv_name(report.data).unwrap_or(b"<none>")
                );
                SCANNING.store(false, Relaxed);
                FOUND.signal(Address { kind: report.addr_kind, addr: report.addr });
                return;
            }
        }
    }
}

fn is_midi_device(adv: &[u8]) -> bool {
    for ad in AdStructure::decode(adv).flatten() {
        match ad {
            AdStructure::CompleteServiceUuids128(uuids)
            | AdStructure::IncompleteServiceUuids128(uuids) => {
                if uuids.contains(&MIDI_SERVICE) {
                    return true;
                }
            }
            AdStructure::CompleteLocalName(name) | AdStructure::ShortenedLocalName(name)
                if contains(name, b"MIDI") || contains(name, b"SMK") =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn adv_name(adv: &[u8]) -> Option<&[u8]> {
    AdStructure::decode(adv).flatten().find_map(|ad| match ad {
        AdStructure::CompleteLocalName(n) | AdStructure::ShortenedLocalName(n) => Some(n),
        _ => None,
    })
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}
