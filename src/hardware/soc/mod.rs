mod mmio;

/// Proof that every other core of the main and companion CPU clusters stays
/// without power for the rest of this boot. It says nothing about other bus
/// masters, such as a boot processor or DMA. Only a SoC adapter can construct
/// one, and it hands out at most one per entry.
#[cfg(feature = "icache")]
pub struct SoleCpu(());

#[cfg(soc = "tegra124")]
pub mod tegra124;
