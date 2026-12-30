//! Everything the protection domains (PDs) share: the seL4 runtime, device
//! register access, touch events, drawing, dates and files. No external crates.
#![no_std]

pub mod battery;
pub mod brcm;
pub mod cert;
pub mod charger;
pub mod control;
pub mod date;
pub mod ecdsa;
pub mod emmc;
pub mod fs;
pub mod gfx;
pub mod http;
pub mod imx;
pub mod input;
pub mod join;
pub mod log;
pub mod map;
pub mod maps;
pub mod memory;
pub mod mmio;
pub mod net;
pub mod nor;
pub mod packets;
pub mod parts;
pub mod places;
pub mod press;
pub mod rt;
pub mod rtc;
pub mod sae;
pub mod scan;
pub mod sdio;
pub mod sha384;
pub mod squash;
pub mod store;
pub mod tcp;
pub mod theme;
pub mod tls;
pub mod update;
pub mod usb;
pub mod usdhc;
pub mod wifi;
pub mod wpa;
