// SPDX-License-Identifier: MPL-2.0

use crate::cpu::{Bus, Cpu, UnsupportedOpcode};

pub const WIDTH: usize = 160;
pub const HEIGHT: usize = 144;
pub const ROM_SIZE: usize = 32 * 1024;

/// A ROM-only DMG test machine. LCD output currently covers the background
/// tile map. It renders a snapshot of VRAM, with no mid-scanline fetch timing.
pub struct Dmg<'rom> {
    pub cpu: Cpu,
    bus: DmgBus<'rom>,
}

impl<'rom> Dmg<'rom> {
    pub fn new(rom: &'rom [u8]) -> Result<Self, &'static str> {
        if rom.len() != ROM_SIZE || rom[0x147] != 0 || rom[0x148] != 0 || rom[0x143] == 0xc0 {
            return Err("Expected a 32 KiB ROM-only Game Boy cartridge");
        }
        let mut io = [0; 128];
        io[0x40] = 0x91;
        io[0x47] = 0xfc;
        Ok(Self {
            cpu: Cpu::dmg_after_boot(),
            bus: DmgBus {
                rom,
                vram: [0; 8192],
                wram: [0; 8192],
                hram: [0; 127],
                io,
                ie: 0,
                lcd_dot: 0,
            },
        })
    }

    pub fn step(&mut self) -> Result<(), UnsupportedOpcode> {
        self.cpu.step(&mut self.bus)
    }

    pub fn background(&self, frame: &mut [u8; WIDTH * HEIGHT]) {
        let bus = &self.bus;
        let control = bus.io[0x40];
        if control & 0x81 != 0x81 {
            frame.fill(255);
            return;
        }
        let map = if control & 8 == 0 { 0x1800 } else { 0x1c00 };
        let palette = bus.io[0x47];
        for (y, row) in frame.chunks_exact_mut(WIDTH).enumerate() {
            let y = usize::from(bus.io[0x42].wrapping_add(y as u8));
            for (x, pixel) in row.iter_mut().enumerate() {
                let x = usize::from(bus.io[0x43].wrapping_add(x as u8));
                let tile = bus.vram[map + (y / 8) * 32 + x / 8];
                let base = if control & 0x10 == 0 {
                    (0x1000 + i16::from(tile as i8) * 16) as usize
                } else {
                    usize::from(tile) * 16
                };
                let plane = base + (y % 8) * 2;
                let shift = 7 - x % 8;
                let color =
                    ((bus.vram[plane] >> shift) & 1) | (((bus.vram[plane + 1] >> shift) & 1) << 1);
                *pixel = 255 - ((palette >> (color * 2)) & 3) * 85;
            }
        }
    }
}

struct DmgBus<'rom> {
    rom: &'rom [u8],
    vram: [u8; 8192],
    wram: [u8; 8192],
    hram: [u8; 127],
    io: [u8; 128],
    ie: u8,
    lcd_dot: u32,
}

impl Bus for DmgBus<'_> {
    fn read(&mut self, address: u16) -> u8 {
        self.idle();
        let offset = usize::from(address);
        match address {
            0x0000..=0x7fff => self.rom[offset],
            0x8000..=0x9fff => self.vram[offset - 0x8000],
            0xc000..=0xfdff => self.wram[offset & 0x1fff],
            0xff00..=0xff7f => self.io[offset - 0xff00],
            0xff80..=0xfffe => self.hram[offset - 0xff80],
            0xffff => self.ie,
            _ => 0xff,
        }
    }

    fn write(&mut self, address: u16, value: u8) {
        self.idle();
        let offset = usize::from(address);
        match address {
            0x8000..=0x9fff => self.vram[offset - 0x8000] = value,
            0xc000..=0xfdff => self.wram[offset & 0x1fff] = value,
            0xff44 => {}
            0xff40 if value & 0x80 == 0 => {
                self.lcd_dot = 0;
                self.io[0x44] = 0;
                self.io[0x40] = value;
            }
            0xff00..=0xff7f => self.io[offset - 0xff00] = value,
            0xff80..=0xfffe => self.hram[offset - 0xff80] = value,
            0xffff => self.ie = value,
            _ => {}
        }
    }

    fn idle(&mut self) {
        if self.io[0x40] & 0x80 == 0 {
            return;
        }
        self.lcd_dot = (self.lcd_dot + 4) % (456 * 154);
        self.io[0x44] = (self.lcd_dot / 456) as u8;
        if self.lcd_dot == 456 * 144 {
            self.io[0x0f] |= 1;
        }
    }

    fn pending_interrupts(&self) -> u8 {
        self.ie & self.io[0x0f]
    }

    fn acknowledge_interrupt(&mut self, line: u8) {
        self.io[0x0f] &= !(1 << line);
    }
}
