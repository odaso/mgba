# mGBA Rust port

This crate ports the mGBA core to Rust, starting with the SM83 instruction
logic used by Game Boy and Game Boy Color. The source baseline is
[mGBA 134f58970928c8459f628e931f8ce00e70c4912f](https://github.com/mgba-emu/mgba/tree/134f58970928c8459f628e931f8ce00e70c4912f).
The translated code is distributed under the MPL-2.0. The crate uses
`no_std` and has no native library or system dependencies.

The SM83 CPU runs DMG and CGB cartridges with ROM-only, MBC1 or MBC5
mapping. The frame renderer covers background, window and OBJs, with
scanline-based timing. Both Acid2 ROMs produce their reference images.
The eleven individual Blargg CPU instruction ROMs passed.

```sh
cargo test --manifest-path rust-core/Cargo.toml
cargo run --manifest-path rust-core/Cargo.toml --example dmg_demo -- /tmp/mgba-rust-demo
cargo run --release --manifest-path rust-core/Cargo.toml --example dmg_rom -- game.gbc /tmp/frame.ppm
```

The core exposes versioned per-ROM snapshots and battery RAM separately.
The desktop Rust examples run headless. The BrickOS web frontend offers an
experimental GB/GBC engine. Audio, pixel-level PPU timing, more mappers and
native BrickOS integration remain pending.

The GBA prototype supports a subset of ARM and Thumb instructions, work RAM,
and bitmap backgrounds in modes 3, 4 and 5. Its demo switches from ARM to Thumb,
writes RGB15 pixels to VRAM and returns to ARM. The tests also execute a ROM
that switches bitmap pages and uses indexed colors. Sprites, affine transforms,
tile modes, additional instructions, interrupts, audio and saves remain pending.

```sh
cargo run --manifest-path rust-core/Cargo.toml --example gba_demo -- /tmp/mgba-rust-gba
```
