# mGBA Rust port

This crate ports the mGBA core to Rust, starting with the SM83 instruction
logic used by Game Boy and Game Boy Color. The source baseline is
[mGBA 134f58970928c8459f628e931f8ce00e70c4912f](https://github.com/mgba-emu/mgba/tree/134f58970928c8459f628e931f8ce00e70c4912f).
The translated code is distributed under the MPL-2.0. The crate uses
`no_std` and has no native library or system dependencies.

The SM83 CPU runs a ROM-only DMG test machine. That machine maps cartridge
ROM, video RAM and work RAM and renders the DMG background from tile data.
The demo program itself copies glyphs and tile IDs from the ROM to VRAM.

```sh
cargo test --manifest-path rust-core/Cargo.toml
cargo run --manifest-path rust-core/Cargo.toml --example dmg_demo -- /tmp/mgba-rust-demo
```

The demo writes its generated cartridge and rendered framebuffer. It starts
at the post-boot entry point. The current renderer covers background tiles
without mid-scanline timing. Sprites, window, input, audio, cartridge banking,
and the remaining device timing are pending. The Brick and browser still use
the production emulator. The GBA prototype supports a subset of ARM and Thumb instructions, work RAM,
and bitmap backgrounds in modes 3, 4 and 5. Its demo switches from ARM to Thumb,
writes RGB15 pixels to VRAM and returns to ARM. The tests also execute a ROM
that switches bitmap pages and uses indexed colors. Sprites, affine transforms,
tile modes, additional instructions, interrupts, audio and saves remain pending.

```sh
cargo run --manifest-path rust-core/Cargo.toml --example gba_demo -- /tmp/mgba-rust-gba
```

Runtime integration will use a resume snapshot per ROM. Starting fresh will
clear that snapshot while preserving battery-backed in-game saves.
