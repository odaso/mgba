// SPDX-License-Identifier: MPL-2.0

use brick_mgba_rust::gba::{Gba, HEIGHT, WIDTH};
use std::{env, fs, io::Write, path::PathBuf};

fn demo_rom() -> [u8; 1024] {
    let mut rom = [0; 1024];
    rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes()); // b $080000c0
    rom[0xa0..0xac].copy_from_slice(b"MGBA RUST   ");
    rom[0xac..0xb0].copy_from_slice(b"ODSO");
    rom[0xb2] = 0x96;
    rom[0xbd] = rom[0xa0..0xbd]
        .iter()
        .fold(0xe7u8, |sum, byte| sum.wrapping_sub(*byte));

    // ARM jumps into Thumb at $080000d0. Thumb draws the same three
    // stripes as the ARM demo, then returns to the ARM loop at $080000cc.
    let arm = [0xe59f_3000u32, 0xe12f_ff13, 0x0800_00d1, 0xeaff_fffe];
    for (chunk, word) in rom[0xc0..0xd0].chunks_exact_mut(4).zip(arm) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    let thumb = [
        0x4813u16, 0x4914, 0x8001, 0x4814, // enable Mode 3, then load VRAM base
        0x4915, 0x4a14, 0x8001, 0x3002, 0x3a01, 0xd1fb, // red stripe
        0x4913, 0x4a11, 0x8001, 0x3002, 0x3a01, 0xd1fb, // green stripe
        0x4911, 0x4a0e, 0x8001, 0x3002, 0x3a01, 0xd1fb, // blue stripe
        0x4b0f, 0x4718, // load ARM address and branch exchange
    ];
    for (chunk, instruction) in rom[0xd0..0x100].chunks_exact_mut(2).zip(thumb) {
        chunk.copy_from_slice(&instruction.to_le_bytes());
    }
    let literals = [
        0x0400_0000,
        0x403,
        0x0600_0000,
        (WIDTH * HEIGHT / 3) as u32,
        0x001f,
        0x07c0,
        0x7c00,
        0x0800_00cc,
    ];
    for (chunk, literal) in rom[0x120..0x140].chunks_exact_mut(4).zip(literals) {
        chunk.copy_from_slice(&literal.to_le_bytes());
    }
    rom
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let folder = PathBuf::from(env::args_os().nth(1).unwrap_or_else(|| ".".into()));
    fs::create_dir_all(&folder)?;
    let rom = demo_rom();
    let mut gba = Gba::new(&rom)?;
    for _ in 0..(WIDTH * HEIGHT * 4 + 32) {
        gba.step().map_err(|error| {
            format!(
                "Unsupported instruction {:08x} at {:08x}",
                error.instruction, error.address,
            )
        })?;
    }
    assert_eq!(gba.program_counter(), 0x0800_00cc);
    let frame = gba.framebuffer().ok_or("ROM did not enable Mode 3")?;
    for (stripe, color) in frame
        .chunks_exact(frame.len() / 3)
        .zip([0x001f, 0x07c0, 0x7c00])
    {
        assert!(stripe.iter().all(|pixel| *pixel == color));
    }
    let mut output = fs::File::create(folder.join("mgba-rust-gba.ppm"))?;
    writeln!(output, "P6\n{WIDTH} {HEIGHT}\n255")?;
    for &pixel in frame {
        let channel = |shift: u32| (((pixel >> shift) & 31) * 255 / 31) as u8;
        output.write_all(&[channel(0), channel(5), channel(10)])?;
    }
    fs::write(folder.join("mgba-rust-gba.gba"), rom)?;
    println!("GBA ROM executed and all 38,400 Mode 3 pixels verified");
    Ok(())
}
