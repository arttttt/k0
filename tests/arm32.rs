//! Model the ARMv7-A cache control without privileged instructions.
#![forbid(unsafe_code)]

#[path = "../src/hardware/arch/arm32/barriers.rs"]
mod barriers;
#[path = "../src/hardware/arch/arm32/cortex_a15.rs"]
mod cortex_a15;
#[path = "../src/hardware/arch/arm32/dcache.rs"]
mod dcache;
#[path = "../src/hardware/arch/arm32/icache.rs"]
mod icache;
#[path = "../src/hardware/arch/arm32/qualified.rs"]
mod qualified;
#[path = "../src/hardware/arch/arm32/registers.rs"]
mod registers;
#[path = "../src/hardware/arch/arm32/span.rs"]
mod span;
#[path = "../src/hardware/arch/arm32/translation.rs"]
mod translation;

#[path = "arm32/dcache.rs"]
mod dcache_ranges;
#[path = "arm32/icache.rs"]
mod icache_order;
#[path = "arm32/registers.rs"]
mod register_fields;
#[path = "arm32/translation.rs"]
mod translation_tables;
