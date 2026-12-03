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

    // The ROM enables Mode 3 and uses a post-indexed STRH loop to fill VRAM.
    // MOV picks one RGB15 color per stripe. SUBS/BNE count the pixels in each stripe.
    let program: [u32; 22] = [
        0xe59f_0048, // ldr r0, display_control
        0xe59f_1048, // ldr r1, display_mode
        0xe0c0_10b0, // strh r1, [r0], #0
        0xe59f_0044, // ldr r0, vram
        0xe3a0_101f, // mov r1, #$001f
        0xe59f_2040, // ldr r2, stripe_pixels
        0xe0c0_10b2, // loop: strh r1, [r0], #2
        0xe252_2001, // subs r2, r2, #1
        0x1aff_fffc, // bne loop
        0xe3a0_1d1f, // mov r1, #$07c0
        0xe59f_202c, // ldr r2, stripe_pixels
        0xe0c0_10b2,
        0xe252_2001,
        0x1aff_fffc,
        0xe3a0_1b1f, // mov r1, #$7c00
        0xe59f_2018, // ldr r2, stripe_pixels
        0xe0c0_10b2,
        0xe252_2001,
        0x1aff_fffc,
        0xeaff_fffe, // b .
        0x0400_0000,
        0x0000_0403,
    ];
    for (index, word) in program
        .into_iter()
        .chain([0x0600_0000, (WIDTH * HEIGHT / 3) as u32])
        .enumerate()
    {
        let start = 0xc0 + index * 4;
        rom[start..start + 4].copy_from_slice(&word.to_le_bytes());
    }
    rom
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let folder = PathBuf::from(env::args_os().nth(1).unwrap_or_else(|| ".".into()));
    fs::create_dir_all(&folder)?;
    let rom = demo_rom();
    let mut gba = Gba::new(&rom)?;
    for _ in 0..(WIDTH * HEIGHT * 3 + 32) {
        gba.step().map_err(|error| {
            format!(
                "Unsupported ARM instruction {:08x} at {:08x}",
                error.instruction, error.address,
            )
        })?;
    }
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
