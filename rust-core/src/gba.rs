// ARM and Thumb instruction behavior adapted from mGBA src/arm/isa-{arm,thumb}.c.
// Copyright (c) 2013-2016 Jeffrey Pfau.
// SPDX-License-Identifier: MPL-2.0

extern crate alloc;
use alloc::{boxed::Box, vec};

pub const WIDTH: usize = 240;
pub const HEIGHT: usize = 160;
const ROM_BASE: u32 = 0x0800_0000;
const PAGE_HALFWORDS: usize = 0xa000 / 2;
const DISPLAY_CONTROL: u32 = 0x0400_0000;

#[derive(Debug, PartialEq, Eq)]
pub struct UnsupportedInstruction {
    pub address: u32,
    pub instruction: u32,
}

/// Minimal ARM/Thumb GBA machine for running bitmap test cartridges.
pub struct Gba<'rom> {
    rom: &'rom [u8],
    registers: [u32; 16],
    flags: Flags,
    thumb: bool,
    dispcnt: u16,
    vram: Box<[u16]>,
    palette: [u16; 512],
    ewram: Box<[u16]>,
    iwram: Box<[u16]>,
}

#[derive(Default)]
struct Flags {
    negative: bool,
    zero: bool,
    carry: bool,
    overflow: bool,
}

impl Flags {
    fn set_result(&mut self, result: u32) {
        self.negative = (result as i32) < 0;
        self.zero = result == 0;
    }

    fn arithmetic(&mut self, lhs: u32, rhs: u32, subtract: bool) -> u32 {
        let (result, carry) = if subtract {
            let (value, borrow) = lhs.overflowing_sub(rhs);
            self.overflow = (lhs as i32).overflowing_sub(rhs as i32).1;
            (value, !borrow)
        } else {
            self.overflow = (lhs as i32).overflowing_add(rhs as i32).1;
            lhs.overflowing_add(rhs)
        };
        self.carry = carry;
        self.set_result(result);
        result
    }

    fn condition(&self, code: u32) -> bool {
        match code {
            0 => self.zero,
            1 => !self.zero,
            2 => self.carry,
            3 => !self.carry,
            4 => self.negative,
            5 => !self.negative,
            6 => self.overflow,
            7 => !self.overflow,
            8 => self.carry && !self.zero,
            9 => !self.carry || self.zero,
            10 => self.negative == self.overflow,
            11 => self.negative != self.overflow,
            12 => !self.zero && self.negative == self.overflow,
            13 => self.zero || self.negative != self.overflow,
            14 => true,
            _ => false,
        }
    }
}

impl<'rom> Gba<'rom> {
    pub fn new(rom: &'rom [u8]) -> Result<Self, &'static str> {
        if !(192..=32 * 1024 * 1024).contains(&rom.len()) || rom[0xb2] != 0x96 {
            return Err("Expected a Game Boy Advance cartridge header");
        }
        let mut registers = [0; 16];
        registers[15] = ROM_BASE;
        Ok(Self {
            rom,
            registers,
            flags: Flags::default(),
            thumb: false,
            dispcnt: 0,
            vram: vec![0; 96 * 1024 / 2].into_boxed_slice(),
            palette: [0; 512],
            ewram: vec![0; 256 * 1024 / 2].into_boxed_slice(),
            iwram: vec![0; 32 * 1024 / 2].into_boxed_slice(),
        })
    }

    fn read_rom(&self, address: u32) -> Option<u32> {
        let offset = address.checked_sub(ROM_BASE)? as usize;
        let bytes = self.rom.get(offset..offset + 4)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn write_halfword(&mut self, address: u32, value: u16) -> bool {
        if address == DISPLAY_CONTROL {
            self.dispcnt = value;
            return true;
        }
        let Some((region, index)) = memory_index(address) else {
            return false;
        };
        match region {
            2 => self.ewram[index] = value,
            3 => self.iwram[index] = value,
            5 => self.palette[index] = value & 0x7fff,
            6 => self.vram[index] = value,
            _ => unreachable!(),
        }
        true
    }

    fn read_halfword(&self, address: u32) -> Option<u16> {
        if address == DISPLAY_CONTROL {
            return Some(self.dispcnt);
        }
        let (region, index) = memory_index(address)?;
        Some(match region {
            2 => self.ewram[index],
            3 => self.iwram[index],
            5 => self.palette[index],
            6 => self.vram[index],
            _ => unreachable!(),
        })
    }

    pub fn program_counter(&self) -> u32 {
        self.registers[15]
    }

    pub fn framebuffer(&self) -> Option<&[u16; WIDTH * HEIGHT]> {
        if self.dispcnt & 0x0487 != 0x0403 {
            return None;
        }
        self.vram[..WIDTH * HEIGHT].try_into().ok()
    }

    /// Render the bitmap background with the default, untransformed BG2
    /// coordinates. Sprite composition and affine registers are separate.
    pub fn render_bitmap(&self, output: &mut [u16; WIDTH * HEIGHT]) -> bool {
        let backdrop = self.palette[0];
        if self.dispcnt & 0x0080 != 0 {
            output.fill(0x7fff);
            return true;
        }
        let mode = self.dispcnt & 7;
        if !(3..=5).contains(&mode) {
            return false;
        }
        if self.dispcnt & 0x0400 == 0 {
            output.fill(backdrop);
            return true;
        }
        let page = if self.dispcnt & 0x0010 == 0 {
            0
        } else {
            PAGE_HALFWORDS
        };
        match mode {
            3 => output.copy_from_slice(&self.vram[..WIDTH * HEIGHT]),
            4 => {
                for (index, pair) in output.chunks_exact_mut(2).enumerate() {
                    let [left, right] = self.vram[page + index].to_le_bytes();
                    pair[0] = self.palette[usize::from(left)];
                    pair[1] = self.palette[usize::from(right)];
                }
            }
            5 => {
                output.fill(backdrop);
                for (y, row) in output.chunks_exact_mut(WIDTH).take(128).enumerate() {
                    let start = page + y * 160;
                    row[..160].copy_from_slice(&self.vram[start..start + 160]);
                }
            }
            _ => unreachable!(),
        }
        for pixel in output {
            *pixel &= 0x7fff;
        }
        true
    }

    pub fn step(&mut self) -> Result<(), UnsupportedInstruction> {
        let address = self.registers[15];
        if self.thumb {
            return self.step_thumb(address);
        }
        let instruction = self.read_rom(address).ok_or(UnsupportedInstruction {
            address,
            instruction: 0,
        })?;
        let unsupported = UnsupportedInstruction {
            address,
            instruction,
        };
        let next = address.wrapping_add(4);
        let pipeline_pc = next.wrapping_add(4);
        if instruction >> 28 == 15 {
            return Err(unsupported);
        }
        if !self.flags.condition(instruction >> 28) {
            self.registers[15] = next;
            return Ok(());
        }

        let rn = ((instruction >> 16) & 15) as usize;
        let rd = ((instruction >> 12) & 15) as usize;
        let base = if rn == 15 {
            pipeline_pc
        } else {
            self.registers[rn]
        };
        if instruction & 0x0fff_fff0 == 0x012f_ff10 {
            let rm = (instruction & 15) as usize;
            self.exchange(if rm == 15 {
                pipeline_pc
            } else {
                self.registers[rm]
            });
            return Ok(());
        }
        let mut new_pc = next;
        match instruction & 0x0e00_0000 {
            // B and BL use the address of the instruction plus eight bytes.
            0x0a00_0000 => {
                let offset = ((instruction << 8) as i32) >> 6;
                if instruction & (1 << 24) != 0 {
                    self.registers[14] = next;
                }
                new_pc = pipeline_pc.wrapping_add_signed(offset);
            }
            // Immediate MOV, ADD and SUB/SUBS.
            0x0200_0000 if rd != 15 => {
                let rotate = ((instruction >> 8) & 15) * 2;
                let operand = (instruction & 255).rotate_right(rotate);
                let set_flags = instruction & (1 << 20) != 0;
                let result = match (instruction >> 21) & 15 {
                    2 if set_flags => self.flags.arithmetic(base, operand, true),
                    4 if set_flags => self.flags.arithmetic(base, operand, false),
                    2 => base.wrapping_sub(operand),
                    4 => base.wrapping_add(operand),
                    13 => {
                        if set_flags {
                            self.flags.set_result(operand);
                            if rotate != 0 {
                                self.flags.carry = operand >> 31 != 0;
                            }
                        }
                        operand
                    }
                    _ => return Err(unsupported),
                };
                self.registers[rd] = result;
            }
            // LDR Rd, [PC, +/- immediate], word literal from cartridge ROM.
            0x0400_0000 if instruction & 0x0f7f_0000 == 0x051f_0000 && rd != 15 => {
                let offset = instruction & 0xfff;
                let location = if instruction & (1 << 23) != 0 {
                    base.wrapping_add(offset)
                } else {
                    base.wrapping_sub(offset)
                };
                self.registers[rd] = self.read_rom(location).ok_or(unsupported)?;
            }
            // STRH Rd, [Rn], +/- immediate, post-indexed.
            0 if instruction & 0x0f70_00f0 == 0x0040_00b0 && rn != 15 && rd != 15 => {
                let offset = ((instruction >> 4) & 0xf0) | (instruction & 15);
                if !self.write_halfword(base, self.registers[rd] as u16) {
                    return Err(unsupported);
                }
                self.registers[rn] = if instruction & (1 << 23) != 0 {
                    base.wrapping_add(offset)
                } else {
                    base.wrapping_sub(offset)
                };
            }
            _ => return Err(unsupported),
        }
        self.registers[15] = new_pc;
        Ok(())
    }

    fn exchange(&mut self, target: u32) {
        self.thumb = target & 1 != 0;
        self.registers[15] = target & if self.thumb { !1 } else { !3 };
    }

    fn step_thumb(&mut self, address: u32) -> Result<(), UnsupportedInstruction> {
        let word = self.read_rom(address & !3).ok_or(UnsupportedInstruction {
            address,
            instruction: 0,
        })?;
        let opcode = u32::from((word >> ((address & 2) * 8)) as u16);
        let unsupported = UnsupportedInstruction {
            address,
            instruction: opcode,
        };
        let pipeline_pc = address.wrapping_add(4);
        let mut next = address.wrapping_add(2);
        match opcode {
            0x2000..=0x3fff => {
                let rd = ((opcode >> 8) & 7) as usize;
                let operand = opcode & 255;
                let old = self.registers[rd];
                match (opcode >> 11) & 3 {
                    0 => {
                        self.registers[rd] = operand;
                        self.flags.set_result(operand);
                    }
                    1 => {
                        self.flags.arithmetic(old, operand, true);
                    }
                    2 => self.registers[rd] = self.flags.arithmetic(old, operand, false),
                    _ => self.registers[rd] = self.flags.arithmetic(old, operand, true),
                }
            }
            0x4700..=0x477f => {
                let rm = ((opcode >> 3) & 15) as usize;
                self.exchange(if rm == 15 {
                    pipeline_pc
                } else {
                    self.registers[rm]
                });
                return Ok(());
            }
            0x4800..=0x4fff => {
                let rd = ((opcode >> 8) & 7) as usize;
                let literal = (pipeline_pc & !3).wrapping_add((opcode & 255) * 4);
                self.registers[rd] = self.read_rom(literal).ok_or(unsupported)?;
            }
            0x8000..=0x8fff => {
                let base = self.registers[((opcode >> 3) & 7) as usize];
                let location = base.wrapping_add(((opcode >> 6) & 31) * 2);
                let rd = (opcode & 7) as usize;
                if opcode & 0x0800 != 0 {
                    self.registers[rd] =
                        u32::from(self.read_halfword(location).ok_or(unsupported)?);
                } else if !self.write_halfword(location, self.registers[rd] as u16) {
                    return Err(unsupported);
                }
            }
            0xd000..=0xddff => {
                if self.flags.condition((opcode >> 8) & 15) {
                    next = pipeline_pc.wrapping_add_signed(i32::from(opcode as i8) * 2);
                }
            }
            0xe000..=0xe7ff => {
                let displacement = ((opcode << 21) as i32) >> 20;
                next = pipeline_pc.wrapping_add_signed(displacement);
            }
            _ => return Err(unsupported),
        }
        self.registers[15] = next;
        Ok(())
    }
}

fn memory_index(address: u32) -> Option<(u32, usize)> {
    let region = address >> 24;
    let offset = address as usize;
    let byte = match region {
        2 => offset & 0x3ffff,
        3 => offset & 0x7fff,
        5 => offset & 0x3ff,
        6 => {
            let mirrored = offset & 0x1ffff;
            if mirrored >= 0x18000 {
                mirrored - 0x8000
            } else {
                mirrored
            }
        }
        _ => return None,
    };
    Some((region, byte / 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_word(rom: &mut [u8], offset: usize, word: u32) {
        rom[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
    }

    #[test]
    fn cartridge_selects_bitmap_pages_and_palette() {
        let mut rom = [0; 512];
        rom[0xb2] = 0x96;
        write_word(&mut rom, 0, 0xea00_002e); // B $080000c0
        let writes = [
            (0x0500_0000, 0x4210),
            (0x0500_0002, 0x001f),
            (0x0500_0004, 0x03e0),
            (0x0600_0000, 0x0201),
            (0x0600_a000, 0x0102),
            (DISPLAY_CONTROL, 0x0404),
            (DISPLAY_CONTROL, 0x0414),
            (0x0600_a000, 0x7c00),
            (DISPLAY_CONTROL, 0x0415),
        ];
        for (index, (address, value)) in writes.into_iter().enumerate() {
            let code = 0xc0 + index * 12;
            let data = 0x140 + index * 8;
            write_word(&mut rom, code, 0xe59f_0000 | ((data - code - 8) as u32));
            write_word(&mut rom, code + 4, 0xe59f_1000 | ((data - code - 8) as u32));
            write_word(&mut rom, code + 8, 0xe0c0_10b0);
            write_word(&mut rom, data, address);
            write_word(&mut rom, data + 4, value);
        }
        let mut gba = Gba::new(&rom).unwrap();
        let mut pixels = [0; WIDTH * HEIGHT];
        gba.step().unwrap();
        for _ in 0..18 {
            gba.step().unwrap();
        }
        assert!(gba.render_bitmap(&mut pixels));
        assert_eq!(pixels[..3], [0x001f, 0x03e0, 0x4210]);
        for _ in 0..3 {
            gba.step().unwrap();
        }
        assert!(gba.render_bitmap(&mut pixels));
        assert_eq!(pixels[..3], [0x03e0, 0x001f, 0x4210]);
        for _ in 0..6 {
            gba.step().unwrap();
        }
        assert!(gba.render_bitmap(&mut pixels));
        assert_eq!(pixels[..2], [0x7c00, 0]);
        assert_eq!(pixels[159], 0);
        assert_eq!(pixels[160], 0x4210);
        assert_eq!(pixels[127 * WIDTH], 0);
        assert_eq!(pixels[128 * WIDTH], 0x4210);
    }

    #[test]
    fn halfword_ram_mirrors_match_the_gba_memory_map() {
        let mut rom = [0; 192];
        rom[0xb2] = 0x96;
        let mut gba = Gba::new(&rom).unwrap();
        for (address, mirror) in [
            (0x0200_0010, 0x0204_0010),
            (0x0300_0010, 0x0300_8010),
            (0x0601_0010, 0x0601_8010),
        ] {
            assert!(gba.write_halfword(address, 0xabcd));
            assert_eq!(gba.read_halfword(mirror), Some(0xabcd));
        }
    }
}
