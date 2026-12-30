// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides which devices plugged into the Mac may be handed to a Space (requirements DV-1 to
//! DV-11).
//!
//! A Space has no device unless the user hands it one, and only of a kind that its settings allow.
//! What a device says about itself is only trusted as a reason to refuse it (DV-10): a device that
//! lies about its kind reaches a Space whose image has no driver for a network card, a typing
//! keyboard, a camera or sound.
//!
//! How it works:
//! 1. A device with a class that is never allowed (network, camera, hub) is refused.
//! 2. A key or a wallet on the built-in list is known by its maker and product numbers.
//! 3. A device with only storage interfaces is a drive.
//! 4. A device that is not on the list but looks like a key can be handed over with Advanced on.
//!    Everything else is refused.
//!
//! Where it fits:
//! - `crates/engine/src/devices.rs` asks it for every device before it offers one. The settings
//!   that allow a kind are in `lib.rs`.

use serde::{Deserialize, Serialize};

/// The kinds of device a Space may be handed (DV-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    SecurityKey,
    HardwareWallet,
    Drive,
}

impl DeviceKind {
    /// Returns whether it holds files, unlike a key or a wallet, which signs things.
    pub fn is_drive(self) -> bool {
        self == DeviceKind::Drive
    }
}

/// Which kinds of device the user allows for a Space (DV-2). A new Space allows none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
pub struct Devices {
    /// Security keys and hardware wallets.
    #[serde(default)]
    pub keys: bool,
    /// Drives. They also need files to be allowed to cross at all ([`crate::Settings::may_have`]).
    #[serde(default)]
    pub drives: bool,
}

impl Devices {
    /// No kind of device.
    pub const NONE: Devices = Devices {
        keys: false,
        drives: false,
    };

    /// Returns whether no kind is allowed.
    pub fn is_none(&self) -> bool {
        *self == Devices::NONE
    }

    /// Returns whether the Space's VM has a USB controller for a device at all (VM-2).
    pub fn any(self) -> bool {
        self.keys || self.drives
    }

    /// Returns whether this kind is switched on.
    pub fn allows(self, kind: DeviceKind) -> bool {
        match kind {
            DeviceKind::SecurityKey | DeviceKind::HardwareWallet => self.keys,
            DeviceKind::Drive => self.drives,
        }
    }

    /// Returns the stricter of the two for each kind.
    pub fn stricter(self, other: Devices) -> Devices {
        Devices {
            keys: self.keys && other.keys,
            drives: self.drives && other.drives,
        }
    }
}

/// What a plugged-in device says about itself, as the Mac reports it before the device is taken.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UsbIdentity {
    /// The maker's number and the product's number, as the USB organisation assigned them or the
    /// maker chose.
    pub vendor: u16,
    pub product: u16,
    /// The class of the whole device; 0 means that its interfaces say.
    pub class: u8,
    /// Each interface's class, subclass and protocol.
    pub interfaces: Vec<(u8, u8, u8)>,
}

/// Why a device is never handed to a Space (DV-4). The app has the sentence for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    /// It gives access to a network that the broker does not control: wired, wireless, or a phone
    /// that shares its connection.
    Network,
    /// A keyboard, mouse or trackpad.
    Typing,
    /// A camera, a microphone or a sound device. A Space's sound goes through its own virtual sound
    /// card, never through a USB device.
    CameraOrSound,
    /// A hub, a dock, a display.
    Hub,
    /// It says it is one kind of device and carries another: a key with a drive inside, or a drive
    /// with a keyboard.
    Mixed,
    /// Nothing that SealedOff knows how to use in a Space.
    Unknown,
}

/// What SealedOff decides about a plugged-in device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "is")]
pub enum Classified {
    /// It is on the list in the signed app (DV-3), which gives its kind and the maker's name.
    Known {
        kind: DeviceKind,
        maker: &'static str,
    },
    /// It is not on the list, but of a kind the rules allow. [`needs_advanced`] says whether it
    /// needs Advanced to be on.
    Unlisted {
        kind: DeviceKind,
    },
    Refused {
        why: Refusal,
    },
}

impl Classified {
    /// Returns the kind it may be handed over as; `None` for one that is refused.
    pub fn kind(&self) -> Option<DeviceKind> {
        match self {
            Classified::Known { kind, .. } | Classified::Unlisted { kind } => Some(*kind),
            Classified::Refused { .. } => None,
        }
    }
}

/// The devices of one maker in the signed app's list. An empty `products` means every product of
/// that maker.
struct Listed {
    vendor: u16,
    products: &'static [u16],
    kind: DeviceKind,
    maker: &'static str,
}

/// The list of known keys and wallets (DV-3). A device in its update mode has another product
/// number, so those numbers are listed too.
///
/// The YubiKey was tried on a Mac (`1050:0407`). The other numbers are the ones their makers
/// publish for Linux (in their udev rules); none of those devices has been tried. Being on the list
/// only lifts the refusal of devices that type: [`classify`] still refuses one that carries more
/// than a key or a wallet does.
const LIST: &[Listed] = &[
    Listed {
        vendor: 0x1050,
        products: &[],
        kind: DeviceKind::SecurityKey,
        maker: "YubiKey",
    },
    Listed {
        vendor: 0x20a0,
        products: &[0x4287, 0x42b1, 0x42b2],
        kind: DeviceKind::SecurityKey,
        maker: "Nitrokey",
    },
    Listed {
        vendor: 0x2c97,
        products: &[],
        kind: DeviceKind::HardwareWallet,
        maker: "Ledger",
    },
    Listed {
        vendor: 0x534c,
        products: &[0x0001],
        kind: DeviceKind::HardwareWallet,
        maker: "Trezor",
    },
    Listed {
        vendor: 0x1209,
        products: &[0x53c0, 0x53c1],
        kind: DeviceKind::HardwareWallet,
        maker: "Trezor",
    },
];

// USB class codes, from "Defined Class Codes" on usb.org.
const AUDIO: u8 = 0x01;
const COMMUNICATIONS: u8 = 0x02;
const HID: u8 = 0x03;
const STORAGE: u8 = 0x08;
const HUB: u8 = 0x09;
const CDC_DATA: u8 = 0x0a;
const SMART_CARD: u8 = 0x0b;
const VIDEO: u8 = 0x0e;
const AUDIO_VIDEO: u8 = 0x10;
const BILLBOARD: u8 = 0x11;
const WIRELESS: u8 = 0xe0;
const MISC: u8 = 0xef;
const APPLICATION: u8 = 0xfe;
const VENDOR: u8 = 0xff;

/// Returns whether a HID interface says that it is a keyboard or a mouse of the simple kind that a
/// computer's firmware can use (subclass 1 is the boot interface; protocol 1 is a keyboard, 2 a
/// mouse).
fn types(i: &(u8, u8, u8)) -> bool {
    i.0 == HID && i.1 == 1 && (i.2 == 1 || i.2 == 2)
}

/// Returns the reason to refuse a device for a class that is never allowed, on the device itself or
/// on any interface, whatever else it has (DV-4). The most serious reason comes first.
fn never(id: &UsbIdentity) -> Option<Refusal> {
    let classes = || std::iter::once(id.class).chain(id.interfaces.iter().map(|i| i.0));
    if classes().any(|c| matches!(c, COMMUNICATIONS | CDC_DATA | WIRELESS)) {
        return Some(Refusal::Network);
    }
    // Remote NDIS and similar network functions use the class "miscellaneous" with a network
    // protocol. The combination 2/1 (interface association) only says how a device groups its
    // interfaces.
    if id
        .interfaces
        .iter()
        .any(|i| i.0 == MISC && !(i.1 == 2 && i.2 == 1))
    {
        return Some(Refusal::Network);
    }
    if classes().any(|c| matches!(c, AUDIO | VIDEO | AUDIO_VIDEO)) {
        return Some(Refusal::CameraOrSound);
    }
    if classes().any(|c| matches!(c, HUB | BILLBOARD)) {
        return Some(Refusal::Hub);
    }
    None
}

/// Decides what kind of device `id` is, and whether it may be handed over (DV-3, DV-4).
pub fn classify(id: &UsbIdentity) -> Classified {
    if let Some(why) = never(id) {
        return Classified::Refused { why };
    }
    let storage = id.interfaces.iter().filter(|i| i.0 == STORAGE).count();
    let listed = LIST.iter().find(|l| {
        l.vendor == id.vendor && (l.products.is_empty() || l.products.contains(&id.product))
    });
    if let Some(l) = listed {
        // A key or wallet has HID, smart-card, vendor-specific and update interfaces, and nothing
        // else. The interface that types one-time passwords says it is a keyboard: that is allowed
        // because the device is on the list, never because of its kind.
        let own = |i: &(u8, u8, u8)| matches!(i.0, HID | SMART_CARD | VENDOR | APPLICATION);
        // A device that shows no interfaces gives nothing to judge it by.
        return if id.interfaces.is_empty() {
            Classified::Refused {
                why: Refusal::Unknown,
            }
        } else if id.interfaces.iter().all(own) {
            Classified::Known {
                kind: l.kind,
                maker: l.maker,
            }
        } else {
            Classified::Refused {
                why: Refusal::Mixed,
            }
        };
    }
    if storage > 0 {
        // A drive must be a drive and nothing else.
        return if storage == id.interfaces.len() && matches!(id.class, 0 | STORAGE) {
            Classified::Unlisted {
                kind: DeviceKind::Drive,
            }
        } else {
            Classified::Refused {
                why: Refusal::Mixed,
            }
        };
    }
    if id.interfaces.iter().any(types) {
        return Classified::Refused {
            why: Refusal::Typing,
        };
    }
    // It is not on the list and does not type. If it has only HID and smart-card interfaces, it
    // counts as a key, which can only be handed over with Advanced on.
    let key_like = !id.interfaces.is_empty()
        && id
            .interfaces
            .iter()
            .all(|i| matches!(i.0, HID | SMART_CARD));
    if key_like {
        return Classified::Unlisted {
            kind: DeviceKind::SecurityKey,
        };
    }
    Classified::Refused {
        why: Refusal::Unknown,
    }
}

/// Returns whether a device can only be handed over with Advanced on: a key or a wallet that is not
/// on the list. A drive is never on the list, since every maker's drive is the same kind of thing,
/// and does not need Advanced.
pub fn needs_advanced(v: &Classified) -> bool {
    matches!(v, Classified::Unlisted { kind } if !kind.is_drive())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(vendor: u16, product: u16, class: u8, interfaces: &[(u8, u8, u8)]) -> UsbIdentity {
        UsbIdentity {
            vendor,
            product,
            class,
            interfaces: interfaces.to_vec(),
        }
    }

    // What two real devices report.
    fn yubikey() -> UsbIdentity {
        dev(0x1050, 0x0407, 0, &[(3, 1, 1), (3, 0, 0), (0x0b, 0, 0)])
    }
    fn stick() -> UsbIdentity {
        dev(0x0781, 0x55b1, 0, &[(8, 6, 0x50)])
    }

    #[test]
    fn a_listed_key_is_known_though_one_side_of_it_says_keyboard() {
        assert_eq!(
            classify(&yubikey()),
            Classified::Known {
                kind: DeviceKind::SecurityKey,
                maker: "YubiKey"
            }
        );
    }

    #[test]
    fn a_keyboard_nobody_listed_is_refused() {
        let keyboard = dev(0x05ac, 0x024f, 0, &[(3, 1, 1), (3, 0, 0)]);
        assert_eq!(
            classify(&keyboard),
            Classified::Refused {
                why: Refusal::Typing
            }
        );
    }

    #[test]
    fn a_drive_is_a_drive_whoever_made_it_and_needs_no_advanced() {
        let v = classify(&stick());
        assert_eq!(v.kind(), Some(DeviceKind::Drive));
        assert!(!needs_advanced(&v));
    }

    #[test]
    fn a_key_off_the_list_needs_advanced() {
        let v = classify(&dev(0x1234, 0x0001, 0, &[(3, 0, 0)]));
        assert_eq!(v.kind(), Some(DeviceKind::SecurityKey));
        assert!(needs_advanced(&v));
    }

    #[test]
    fn anything_that_gives_a_network_is_refused_first() {
        // The network adapter in a dock (a Realtek RTL8156): vendor-specific and CDC interfaces.
        for interfaces in [
            &[(2u8, 6u8, 0u8), (0x0a, 0, 0)][..],
            &[(0xe0, 1, 1)][..],
            &[(0xef, 4, 1), (0x0a, 0, 0)][..],
            // A phone that offers its files and its network connection.
            &[(8, 6, 0x50), (2, 2, 1)][..],
        ] {
            assert_eq!(
                classify(&dev(0x0bda, 0x8156, 0, interfaces)),
                Classified::Refused {
                    why: Refusal::Network
                },
                "{interfaces:?}"
            );
        }
        // A network interface is refused even in a device from a listed maker.
        assert_eq!(
            classify(&dev(0x1050, 0x0407, 0, &[(3, 0, 0), (2, 6, 0)])),
            Classified::Refused {
                why: Refusal::Network
            }
        );
    }

    #[test]
    fn cameras_sound_and_hubs_are_refused() {
        let why = |class, i: &[(u8, u8, u8)]| match classify(&dev(1, 1, class, i)) {
            Classified::Refused { why } => why,
            v => panic!("{v:?}"),
        };
        assert_eq!(why(0, &[(1, 1, 0)]), Refusal::CameraOrSound);
        assert_eq!(
            why(0xef, &[(0x0e, 1, 0), (0x0e, 2, 0)]),
            Refusal::CameraOrSound
        );
        assert_eq!(why(9, &[(9, 0, 0)]), Refusal::Hub);
        assert_eq!(why(0x11, &[(0x11, 0, 0)]), Refusal::Hub);
    }

    #[test]
    fn a_device_that_is_two_things_is_refused() {
        // A "drive" that can also type, the oldest trick.
        assert_eq!(
            classify(&dev(0x0781, 0x55b1, 0, &[(8, 6, 0x50), (3, 1, 1)])),
            Classified::Refused {
                why: Refusal::Mixed
            }
        );
        // A listed key with a drive inside it.
        assert_eq!(
            classify(&dev(0x1050, 0x0407, 0, &[(3, 0, 0), (8, 6, 0x50)])),
            Classified::Refused {
                why: Refusal::Mixed
            }
        );
    }

    #[test]
    fn a_wallet_in_its_update_mode_is_the_same_maker() {
        for product in [0x53c0, 0x53c1] {
            assert_eq!(
                classify(&dev(0x1209, product, 0, &[(0xff, 0, 0)])),
                Classified::Known {
                    kind: DeviceKind::HardwareWallet,
                    maker: "Trezor"
                }
            );
        }
    }

    #[test]
    fn something_else_is_refused_as_unknown() {
        assert_eq!(
            classify(&dev(0x1366, 0x0101, 0, &[(0xff, 0xff, 0xff)])),
            Classified::Refused {
                why: Refusal::Unknown
            }
        );
        assert_eq!(
            classify(&dev(1, 1, 0, &[])),
            Classified::Refused {
                why: Refusal::Unknown
            }
        );
    }

    #[test]
    fn a_space_allows_only_the_kinds_its_owner_chose() {
        let keys = Devices {
            keys: true,
            drives: false,
        };
        assert!(keys.allows(DeviceKind::SecurityKey) && keys.allows(DeviceKind::HardwareWallet));
        assert!(!keys.allows(DeviceKind::Drive));
        assert!(!Devices::NONE.any() && keys.any());
        let both = Devices {
            keys: true,
            drives: true,
        };
        assert_eq!(both.stricter(keys), keys);
        assert_eq!(keys.stricter(Devices::NONE), Devices::NONE);
    }
}
