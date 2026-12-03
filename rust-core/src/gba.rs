// ARM instruction behavior adapted from mGBA src/arm/isa-arm.c.
// Copyright (c) 2013-2016 Jeffrey Pfau.
// SPDX-License-Identifier: MPL-2.0

pub const WIDTH: usize = 240;
pub const HEIGHT: usize = 160;
const ROM_BASE: u32 = 0x0800_0000;
const VRAM_BASE: u32 = 0x0600_0000;
const DISPLAY_CONTROL: u32 = 0x0400_0000;

#[derive(Debug, PartialEq, Eq)]
pub struct UnsupportedInstruction {
    pub address: u32,
    pub instruction: u32,
}

/// Minimal ARM-state GBA machine for running Mode 3 test cartridges.
pub struct Gba<'rom> {
    rom: &'rom [u8],
    registers: [u32; 16],
    zero: bool,
    dispcnt: u16,
    vram: [u16; WIDTH * HEIGHT],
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
            zero: false,
            dispcnt: 0,
            vram: [0; WIDTH * HEIGHT],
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
        let Some(index) = (address & !1).checked_sub(VRAM_BASE) else {
            return false;
        };
        let Some(pixel) = self.vram.get_mut((index / 2) as usize) else {
            return false;
        };
        *pixel = value;
        true
    }

    pub fn framebuffer(&self) -> Option<&[u16; WIDTH * HEIGHT]> {
        (self.dispcnt & 0x0487 == 0x0403).then_some(&self.vram)
    }

    pub fn step(&mut self) -> Result<(), UnsupportedInstruction> {
        let address = self.registers[15];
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
        let condition = match instruction >> 28 {
            0 => self.zero,
            1 => !self.zero,
            14 => true,
            _ => return Err(unsupported),
        };
        if !condition {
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
                let operand = (instruction & 255).rotate_right(((instruction >> 8) & 15) * 2);
                let result = match (instruction >> 21) & 15 {
                    2 => base.wrapping_sub(operand),
                    4 => base.wrapping_add(operand),
                    13 => operand,
                    _ => return Err(unsupported),
                };
                self.registers[rd] = result;
                if instruction & (1 << 20) != 0 {
                    self.zero = result == 0;
                }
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
}
