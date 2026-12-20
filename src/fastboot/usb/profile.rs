//! Trusted inputs provided by the port before exposing any USB endpoint.
use super::{
    Session,
    control::{Device, Speed},
};

pub struct Identity<'a> {
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial: &'a str,
    pub product: &'a str,
}

pub struct Profile<'a> {
    identity: Identity<'a>,
    digest: [u8; 32],
}

impl<'a> Profile<'a> {
    /// Only call on an explicit local entry request. The identity belongs
    /// to the product owner. The download pin comes from the trusted boot
    /// profile and cannot be supplied by the USB host.
    pub fn new(identity: Identity<'a>, digest: [u8; 32]) -> Option<Self> {
        (identity.valid() && digest != [0; 32]).then_some(Self { identity, digest })
    }
    pub fn open<'b>(&'b self, speed: Speed, ram: &'b mut [u8]) -> Option<Device<'b>> {
        let session = Session::new(self.identity.product, ram, self.digest)?;
        Some(Device::new(
            session,
            speed,
            self.identity.vendor_id,
            self.identity.product_id,
            self.identity.serial,
        ))
    }
}
impl Identity<'_> {
    fn valid(&self) -> bool {
        !matches!(self.vendor_id, 0 | u16::MAX)
            && !matches!(self.product_id, 0 | u16::MAX)
            && !self.serial.is_empty()
            && self.serial.len() <= 30
            && self.serial.bytes().all(|c| c.is_ascii_alphanumeric())
            && super::super::valid_product(self.product.as_bytes())
    }
}
