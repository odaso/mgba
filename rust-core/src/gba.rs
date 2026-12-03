// ARM and Thumb instruction behavior adapted from mGBA src/arm/isa-{arm,thumb}.c.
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

/// Minimal ARM/Thumb GBA machine for running Mode 3 test cartridges.
pub struct Gba<'rom> {
    rom: &'rom [u8],
    registers: [u32; 16],
    flags: Flags,
    thumb: bool,
    dispcnt: u16,
    vram: [u16; WIDTH * HEIGHT],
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

    pub fn program_counter(&self) -> u32 {
        self.registers[15]
    }

    pub fn framebuffer(&self) -> Option<&[u16; WIDTH * HEIGHT]> {
        (self.dispcnt & 0x0487 == 0x0403).then_some(&self.vram)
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
            0x8000..=0x87ff => {
                let base = self.registers[((opcode >> 3) & 7) as usize];
                let location = base.wrapping_add(((opcode >> 6) & 31) * 2);
                if !self.write_halfword(location, self.registers[(opcode & 7) as usize] as u16) {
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
