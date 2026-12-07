//! What some USB audio devices need beyond their descriptors, as Linux's snd-usb-audio
//! records it (sound/usb/quirks.c, clock.c, mixer.c) and other Android players found.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Quirks {
    /// Waits after each class request, in milliseconds.
    pub(super) control_delay_ms: u64,
    /// Waits 50 ms after each interface setting.
    pub(super) interface_delay: bool,
    /// A USB Audio Class 2 device that takes its rate only once its alternate setting is set.
    pub(super) interface_first: bool,
    /// Its rate reads back wrong or not at all.
    pub(super) no_rate_readback: bool,
    /// It swaps the 44.1 kHz and 48 kHz families.
    pub(super) partner_rate: bool,
    /// Its volume range isn't in decibels.
    pub(super) no_volume: bool,
}

const NONE: Quirks = Quirks {
    control_delay_ms: 0,
    interface_delay: false,
    interface_first: false,
    no_rate_readback: false,
    partner_rate: false,
    no_volume: false,
};
const DELAY_20: Quirks = Quirks {
    control_delay_ms: 20,
    ..NONE
};
const DELAY_2: Quirks = Quirks {
    control_delay_ms: 2,
    ..NONE
};
const SLOW_INTERFACE: Quirks = Quirks {
    interface_delay: true,
    ..NONE
};
const NO_READBACK: Quirks = Quirks {
    no_rate_readback: true,
    ..NONE
};

/// Devices by vendor and product, or every product of a vendor.
const TABLE: &[(u16, Option<u16>, Quirks)] = &[
    // Sony NW-A45 as a DAC, LH Labs Geek Out 1V5.
    (
        0x054c,
        Some(0x0b8c),
        Quirks {
            interface_first: true,
            ..NONE
        },
    ),
    (
        0x2522,
        Some(0x0007),
        Quirks {
            interface_first: true,
            ..NONE
        },
    ),
    // NUX NAI-24.
    (
        0x3703,
        Some(0x2000),
        Quirks {
            partner_rate: true,
            ..NONE
        },
    ),
    // TEAC and Esoteric, Playback Design.
    (
        0x0644,
        None,
        Quirks {
            control_delay_ms: 20,
            interface_delay: true,
            ..NONE
        },
    ),
    (
        0x23ba,
        None,
        Quirks {
            control_delay_ms: 20,
            interface_delay: true,
            ..NONE
        },
    ),
    // Denon and Marantz, Luxman.
    (0x154e, Some(0x1002), DELAY_20),
    (0x154e, Some(0x1003), DELAY_20),
    (0x154e, Some(0x3005), DELAY_20),
    (0x154e, Some(0x3006), DELAY_20),
    (0x1852, Some(0x5062), DELAY_20),
    (0x1852, Some(0x5065), DELAY_20),
    (0x3255, Some(0x0000), DELAY_20),
    // Moondrop Moonriver2 Ti; iBasso DC-Elite and DC07 Pro.
    (0x2fc6, Some(0xf06b), DELAY_20),
    (0x2fc6, Some(0xf0b5), DELAY_2),
    (0x2fc6, Some(0xf0b7), DELAY_2),
    // Samsung's AKG USB-C headset, Spacetouch.
    (
        0x04e8,
        Some(0xa051),
        Quirks {
            control_delay_ms: 5,
            ..NONE
        },
    ),
    (
        0x0666,
        Some(0x0880),
        Quirks {
            control_delay_ms: 5,
            ..NONE
        },
    ),
    // Vivo USB-C headsets, Kingston HyperX, Jabra, a C-Media dongle, Logitech.
    (0x2d95, Some(0x8011), DELAY_2),
    (0x2d95, Some(0x8021), DELAY_2),
    (0x0951, Some(0x16ad), DELAY_2),
    (0x0b0e, Some(0x0349), DELAY_2),
    (0x0d8c, Some(0x0014), DELAY_2),
    (0x046d, None, DELAY_2),
    // Huawei's USB-C headset and Jieli-based dongles.
    (0x12d1, Some(0x3a07), SLOW_INTERFACE),
    (0x001f, Some(0x0b21), SLOW_INTERFACE),
    (0x0124, Some(0x0c21), SLOW_INTERFACE),
    (0x0bda, Some(0x8808), SLOW_INTERFACE),
    (0x3302, Some(0x17c2), SLOW_INTERFACE),
    (0x36f9, Some(0xc009), SLOW_INTERFACE),
    // Plantronics, Phoenix.
    (
        0x047f,
        None,
        Quirks {
            control_delay_ms: 20,
            no_rate_readback: true,
            ..NONE
        },
    ),
    (0x1de7, None, NO_READBACK),
    // AudioQuest DragonFly, JBL Pebbles: their volume isn't in decibels either.
    (
        0x21b4,
        Some(0x0081),
        Quirks {
            no_rate_readback: true,
            no_volume: true,
            ..NONE
        },
    ),
    (
        0x05fc,
        Some(0x0231),
        Quirks {
            no_rate_readback: true,
            no_volume: true,
            ..NONE
        },
    ),
    // Benchmark DAC1 Pre, Audioengine D1, Bose Companion 5, Dell AE515, Fosi DS2.
    (0x04d8, Some(0xfeea), NO_READBACK),
    (0x1101, Some(0x0003), NO_READBACK),
    (0x2912, Some(0x30c8), NO_READBACK),
    (0x05a7, Some(0x1020), NO_READBACK),
    (0x413c, Some(0xa506), NO_READBACK),
    (0x262a, Some(0x0001), NO_READBACK),
    // Hotone.
    (
        0x84ef,
        Some(0x0082),
        Quirks {
            no_volume: true,
            ..NONE
        },
    ),
];

/// The quirks of the device with `vendor` and `product`.
pub(super) fn of(vendor: u16, product: u16) -> Quirks {
    TABLE
        .iter()
        .filter(|(listed, listed_product, _)| {
            *listed == vendor && listed_product.is_none_or(|listed| listed == product)
        })
        .fold(NONE, |found, (_, _, quirks)| Quirks {
            control_delay_ms: found.control_delay_ms.max(quirks.control_delay_ms),
            interface_delay: found.interface_delay || quirks.interface_delay,
            interface_first: found.interface_first || quirks.interface_first,
            no_rate_readback: found.no_rate_readback || quirks.no_rate_readback,
            partner_rate: found.partner_rate || quirks.partner_rate,
            no_volume: found.no_volume || quirks.no_volume,
        })
}
