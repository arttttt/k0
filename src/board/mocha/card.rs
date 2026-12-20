//! Bind the selected card protocol to its one-shot host session.
use k0::{
    drivers::{
        Timer,
        mmc::{
            Error, UserArea,
            tegra::{Controller, Observation, Port, Session, SessionError},
        },
    },
    storage::ReadBlocks,
};

#[derive(Default)]
pub(super) struct Measurements {
    pub host: Observation,
    pub sectors: u32,
}

pub(super) struct Card<'io, 'out, R, T> {
    pub controller: Controller<'io, R, T>,
    pub ready: bool,
    pub device: k0::config::request::BootDevice,
    pub observer: Option<&'out mut Measurements>,
}

impl<R: Port, T: Timer> Card<'_, '_, R, T> {
    pub fn read<O>(
        self,
        run: impl FnOnce(&mut UserArea<'_, Session<'_, R, T>>) -> Result<O, Error>,
    ) -> Result<O, SessionError> {
        let (host, sectors) = match self.observer {
            Some(m) => (Some(&mut m.host), Some(&mut m.sectors)),
            None => (None, None),
        };
        self.controller.with_host(self.ready, host, |session| {
            use k0::config::request::BootDevice;
            let mut disk = match self.device {
                BootDevice::Emmc => UserArea::identify(session)?,
                #[cfg(feature = "sd")]
                BootDevice::Sd => k0::drivers::mmc::sd::identify(session)?,
            };
            if let Some(count) = sectors {
                *count = disk.sectors();
            }
            run(&mut disk)
        })
    }
}
