//! Freestanding model entry. All memory comes from the ARM test runner.
#![no_std]
#![forbid(unsafe_code)]
use k0::{
    loader::release::{
        Policy,
        trial::{Binding, Choice, DedicatedState, Kit, StateIo, Store},
    },
    storage::{Block, ReadBlocks},
};

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

struct Disk<'a> {
    sectors: &'a mut [Block; 64],
    fault: u32,
    step: u32,
}
impl ReadBlocks for Disk<'_> {
    type Error = ();
    fn sectors(&self) -> u32 {
        64
    }
    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), ()> {
        *out = *self.sectors.get(lba as usize).ok_or(())?;
        Ok(())
    }
}
impl DedicatedState for Disk<'_> {
    const STATE_LABEL: &'static str = "K0STATE";
}
impl StateIo for Disk<'_> {
    fn write_record(&mut self, op: k0::loader::release::trial::Write<'_>) -> Result<(), ()> {
        let (lba, data) = (op.sector(), op.bytes());
        self.step += 1;
        if self.step == self.fault {
            return Err(());
        }
        self.step += 1;
        let size = if self.step == self.fault { 256 } else { 512 };
        self.sectors.get_mut(lba as usize).ok_or(())?[..size].copy_from_slice(&data[..size]);
        if size != 512 {
            return Err(());
        }
        self.step += 1;
        if self.step == self.fault {
            return Err(());
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), ()> {
        self.step += 1;
        if self.step == self.fault {
            return Err(());
        }
        Ok(())
    }
}

#[inline(never)]
pub extern "C" fn simulate_trial(
    disk: &mut [[u8; 512]; 64],
    config: &[u8; 608],
    ticket: &mut [u8; 41],
    operation: u32,
) -> u32 {
    let (key, bytes) = config.split_first_chunk::<32>().unwrap();
    let policy = Policy {
        key,
        device: "mocha",
        system: "smokemainline-armhf-v1",
        archive_sha256: None,
        kernel_version: None,
    };
    let plan: &[u8; 576] = bytes.try_into().unwrap();
    let Some(binding) = Binding::from_plan(plan, &policy, "APP") else {
        return 10;
    };
    let kit = Kit {
        archive: plan[448..480].try_into().unwrap(),
        descriptor: plan[480..512].try_into().unwrap(),
    };
    let mut device = Disk {
        sectors: disk,
        step: 0,
        fault: operation & 0xff,
    };
    let Ok(mut store) = Store::open(&mut device, binding) else {
        return 11;
    };
    match operation >> 8 {
        1 => {
            return if store.initialize_new_generation().is_ok() {
                1
            } else {
                12
            };
        }
        2 => {
            return if store.confirm(ticket, kit, true).is_ok() {
                2
            } else {
                13
            };
        }
        _ => {}
    }
    match store.select(Some(kit), true, || true) {
        Ok(Choice::Working) => 3,
        Ok(Choice::Trial(t)) => {
            *ticket = t.chosen();
            4
        }
        Ok(Choice::Confirmed) => 5,
        Err(_) => 6,
    }
}
