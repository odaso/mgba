// SPDX-License-Identifier: MPL-2.0

use brick_mgba_rust::dmg::{Dmg, HEIGHT, WIDTH};
use std::{
    env, fs,
    io::{self, Write},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: dmg_rom ROM FRAME.pgm [max instructions]")?;
    let destination = args.next().ok_or("specify a framebuffer output file")?;
    let limit = args
        .next()
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(1_000_000);
    let data = fs::read(path)?;
    let mut dmg = Dmg::new(&data)?;
    let mut serial = io::stdout().lock();
    for _ in 0..limit {
        dmg.step().map_err(|error| {
            format!(
                "Unsupported opcode {:02x} at {:04x}",
                error.opcode, error.address
            )
        })?;
        if let Some(byte) = dmg.take_serial_byte() {
            serial.write_all(&[byte])?;
        }
    }
    serial.flush()?;
    let mut output = fs::File::create(destination)?;
    if dmg.is_color() {
        writeln!(output, "P6\n{WIDTH} {HEIGHT}\n255")?;
        for &pixel in dmg.framebuffer() {
            let expand = |shift: u32| {
                let channel = ((pixel >> shift) & 31) as u8;
                (channel << 3) | (channel >> 2)
            };
            output.write_all(&[expand(0), expand(5), expand(10)])?;
        }
    } else {
        writeln!(output, "P5\n{WIDTH} {HEIGHT}\n255")?;
        let bytes = dmg.framebuffer().map(|pixel| pixel as u8);
        output.write_all(&bytes)?;
    }
    Ok(())
}
