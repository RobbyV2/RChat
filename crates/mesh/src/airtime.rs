//! LoRa time on air (Semtech SX127x/SX126x formula) for Meshtastic's modem presets.

#[derive(Clone, Copy, Debug)]
pub struct Preset {
    pub name: &'static str,
    pub sf: u32,
    pub bw_hz: u32,
    /// Coding rate denominator: 5 for 4/5, 8 for 4/8.
    pub cr: u32,
    /// The default seconds between one device's mesh messages on this preset.
    pub rate_secs: u32,
}

pub const PRESETS: [Preset; 8] = [
    Preset {
        name: "SHORT_TURBO",
        sf: 7,
        bw_hz: 500_000,
        cr: 5,
        rate_secs: 30,
    },
    Preset {
        name: "SHORT_FAST",
        sf: 7,
        bw_hz: 250_000,
        cr: 5,
        rate_secs: 30,
    },
    Preset {
        name: "SHORT_SLOW",
        sf: 8,
        bw_hz: 250_000,
        cr: 5,
        rate_secs: 30,
    },
    Preset {
        name: "MEDIUM_FAST",
        sf: 9,
        bw_hz: 250_000,
        cr: 5,
        rate_secs: 30,
    },
    Preset {
        name: "MEDIUM_SLOW",
        sf: 10,
        bw_hz: 250_000,
        cr: 5,
        rate_secs: 60,
    },
    Preset {
        name: "LONG_FAST",
        sf: 11,
        bw_hz: 250_000,
        cr: 5,
        rate_secs: 120,
    },
    Preset {
        name: "LONG_MODERATE",
        sf: 11,
        bw_hz: 125_000,
        cr: 8,
        rate_secs: 360,
    },
    Preset {
        name: "LONG_SLOW",
        sf: 12,
        bw_hz: 125_000,
        cr: 8,
        rate_secs: 600,
    },
];

/// Meshtastic sends a 16-symbol preamble with an explicit header and CRC.
pub const PREAMBLE: f64 = 16.0;

/// Milliseconds on air for `bytes` of LoRa payload (Meshtastic header included by the caller).
pub fn ms(p: &Preset, bytes: usize) -> f64 {
    let tsym = f64::from(1u32 << p.sf.min(31)) / f64::from(p.bw_hz) * 1000.0;
    let de = if tsym > 16.0 { 1.0 } else { 0.0 };
    let sf = f64::from(p.sf);
    let num = 8.0 * bytes as f64 - 4.0 * sf + 28.0 + 16.0;
    let den = 4.0 * (sf - 2.0 * de);
    let payload = 8.0 + ((num / den).ceil() * f64::from(p.cr)).max(0.0);
    (PREAMBLE + 4.25 + payload) * tsym
}

/// Radio bytes of a frame: Meshtastic's 16-byte header, the Data overhead, our frame, and the
/// 12-byte tag of AES-CCM channels when `ccm`.
pub fn radio_bytes(frame: usize, ccm: bool) -> usize {
    frame.saturating_add(
        crate::budget::MESH_HEADER
            + crate::budget::DATA_OVERHEAD
            + if ccm { crate::budget::MESH_TAG } else { 0 },
    )
}

/// The share of a channel's time one device uses at its preset's default rate with full
/// frames over `hops` relays.
pub fn channel_share(p: &Preset, hops: u32) -> f64 {
    (f64::from(hops) + 1.0) * ms(p, radio_bytes(crate::budget::FRAME_MAX, false))
        / (f64::from(p.rate_secs) * 1000.0)
}
