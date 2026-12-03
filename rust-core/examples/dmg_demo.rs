// SPDX-License-Identifier: MPL-2.0

use brick_mgba_rust::dmg::{Dmg, HEIGHT, ROM_SIZE, WIDTH};
use std::{env, fs, io::Write, path::PathBuf};

const LETTERS: [[u8; 7]; 9] = [
    [17, 27, 21, 21, 17, 17, 17], // M
    [14, 17, 16, 23, 17, 17, 14], // G
    [30, 17, 17, 30, 17, 17, 30], // B
    [14, 17, 17, 31, 17, 17, 17], // A
    [30, 17, 17, 30, 20, 18, 17], // R
    [17, 17, 17, 17, 17, 17, 14], // U
    [15, 16, 16, 14, 1, 1, 30],   // S
    [31, 4, 4, 4, 4, 4, 4],       // T
    [0, 1, 2, 20, 8, 0, 0],       // check mark
];

fn demo_rom() -> [u8; ROM_SIZE] {
    let mut rom = [0; ROM_SIZE];
    rom[0x100..0x103].copy_from_slice(&[0xc3, 0x50, 1]); // jp $0150
    rom[0x134..0x13d].copy_from_slice(b"MGBA RUST");
    rom[0x14d] = rom[0x134..0x14d]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_sub(*byte).wrapping_sub(1));

    // This program runs on the emulated CPU and writes all tile and map data.
    let program = [
        0xf3, // di
        0xaf, // xor a
        0xe0, 0x40, // ldh [$40], a     ; disable LCD
        0x21, 0x00, 0x80, // ld hl, $8000     ; tile data destination
        0x11, 0x00, 0x02, // ld de, $0200     ; tile data in ROM
        0x06, 160, // ld b, 160
        0x1a, 0x13, 0x22, // copy: ld a, [de]; inc de; ld [hl+], a
        0x05, 0x20, 0xfa, // dec b; jr nz, copy
        0x21, 0x05, 0x99, // ld hl, $9905    ; middle of the background map
        0x11, 0xa0, 0x02, // ld de, $02a0    ; tile IDs in ROM
        0x06, 10, // ld b, 10
        0x1a, 0x13, 0x22, 0x05, 0x20, 0xfa, 0x3e, 0xe4, 0xe0, 0x47, // grayscale palette
        0x3e, 0x91, 0xe0, 0x40, // enable background and LCD
        0x76, // halt
    ];
    rom[0x150..0x150 + program.len()].copy_from_slice(&program);
    for (index, glyph) in LETTERS.iter().enumerate() {
        for (row, pattern) in glyph.iter().enumerate() {
            let address = 0x210 + index * 16 + row * 2;
            rom[address..address + 2].fill(pattern << 2);
        }
    }
    rom[0x2a0..0x2aa].copy_from_slice(&[1, 2, 3, 4, 0, 5, 6, 7, 8, 9]);
    rom
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let folder = PathBuf::from(env::args_os().nth(1).unwrap_or_else(|| ".".into()));
    fs::create_dir_all(&folder)?;
    let rom = demo_rom();
    let mut dmg = Dmg::new(&rom)?;
    for _ in 0..2000 {
        dmg.step().map_err(|error| {
            format!(
                "Unsupported opcode {:02x} at {:04x}",
                error.opcode, error.address
            )
        })?;
    }
    let mut image = [0; WIDTH * HEIGHT];
    dmg.background(&mut image);
    assert_eq!(
        image[64 * WIDTH + 41],
        0,
        "the ROM must draw its first glyph"
    );
    assert_eq!(image[64 * WIDTH], 255, "unused tiles must remain white");
    let file = folder.join("mgba-rust-demo.pgm");
    let mut output = fs::File::create(&file)?;
    writeln!(output, "P5\n{WIDTH} {HEIGHT}\n255")?;
    output.write_all(&image)?;
    fs::write(folder.join("mgba-rust-demo.gb"), rom)?;
    println!("ROM executed and framebuffer saved to {}", file.display());
    Ok(())
}
