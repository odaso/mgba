# mGBA Rust port

This crate ports the mGBA core to Rust, starting with the SM83 instruction
logic used by Game Boy and Game Boy Color. The source baseline is
[mGBA 134f58970928c8459f628e931f8ce00e70c4912f](https://github.com/mgba-emu/mgba/tree/134f58970928c8459f628e931f8ce00e70c4912f).
The translated code is distributed under the MPL-2.0. The crate uses
`no_std` and has no native library or system dependencies.

The current code implements the accumulator and CB-prefixed instruction data
and flag operations from `src/sm83/isa-sm83.c`. The CPU now executes load, ALU, CB-prefixed and jump instructions, stack
operations, interrupt entry, delayed interrupt enable, and HALT. The remaining
opcodes, Game Boy memory bus, cartridge controllers, video, and audio are pending. The
crate is not yet a ROM runner and is not wired into the running emulator.
Game Boy Advance also requires a separate ARM7TDMI core and GBA peripherals.

Run `cargo test --manifest-path rust-core/Cargo.toml` from the repository root.

The runtime integration will use an automatic resume snapshot per ROM.
It will save on exit, restore on reopening, and offer a fresh start by
clearing the resume snapshot. Battery-backed in-game saves are separate.
