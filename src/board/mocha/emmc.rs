//! Compose the board's SDMMC host with its soldered eMMC user area.
use k0::{
    drivers::{
        Timer,
        mmc::{
            Error, UserArea,
            tegra::{Controller, Observation, Port, Session},
        },
    },
    storage::ReadBlocks,
};

#[derive(Default)]
pub(super) struct Measurements {
    pub host: Observation,
    pub sectors: u32,
}

pub(super) struct Emmc<'io, 'out, R, T> {
    pub controller: Controller<'io, R, T>,
    pub ready: bool,
    pub observer: Option<&'out mut Measurements>,
}

impl<R: Port, T: Timer> Emmc<'_, '_, R, T> {
    pub fn read<O>(
        self,
        run: impl FnOnce(&mut UserArea<'_, Session<'_, R, T>>) -> Result<O, Error>,
    ) -> Result<O, Error> {
        let (host, sectors) = match self.observer {
            Some(m) => (Some(&mut m.host), Some(&mut m.sectors)),
            None => (None, None),
        };
        self.controller.with_host(self.ready, host, |session| {
            let mut disk = UserArea::identify(session)?;
            if let Some(count) = sectors {
                *count = disk.sectors();
            }
            run(&mut disk)
        })
    }
}
