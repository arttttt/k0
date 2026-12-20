//! Mocha's K0BR v1 mapping. Ordinary requests have no fixed location.
use k0::{
    boot::Error,
    config::request::{BootDevice, Handoff},
    formats::k0br::KitSource,
    loader::release::report::Report,
};

pub fn for_request(inputs: &Handoff<'_>) -> Result<Report, Error> {
    let source = if inputs.boot_result.is_some() {
        let location = inputs.source.as_ref().ok_or(Error::Tree)?;
        match (inputs.device, location.partition()) {
            (BootDevice::Emmc, label) if KitSource::EmmcApp.matches(label) => {
                Some(KitSource::EmmcApp)
            }
            _ => return Err(Error::Tree),
        }
    } else {
        None
    };
    let profile = inputs
        .verification
        .as_ref()
        .map(|v| v.profile)
        .unwrap_or_default();
    Ok(Report::new(profile, source))
}
