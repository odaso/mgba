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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    cpsr_control: u8,
    banked_sp_lr: [[u32; 2]; 6],
    fiq_registers: [u32; 5],
    dispcnt: u16,
    green_swap: u16,
    vram: Box<[u16]>,
    palette: [u16; 512],
    oam: [u16; 512],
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
            cpsr_control: 0x1f,
            banked_sp_lr: [[0; 2]; 6],
            fiq_registers: [0; 5],
            dispcnt: 0,
            green_swap: 0,
            vram: vec![0; 96 * 1024 / 2].into_boxed_slice(),
            palette: [0; 512],
            oam: [0; 512],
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
        if address == DISPLAY_CONTROL + 2 {
            self.green_swap = value & 1;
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
            7 => self.oam[index] = value,
            _ => unreachable!(),
        }
        true
    }

    fn read_halfword(&self, address: u32) -> Option<u16> {
        if address == DISPLAY_CONTROL {
            return Some(self.dispcnt);
        }
        if address == DISPLAY_CONTROL + 2 {
            return Some(self.green_swap);
        }
        let (region, index) = memory_index(address)?;
        Some(match region {
            2 => self.ewram[index],
            3 => self.iwram[index],
            5 => self.palette[index],
            6 => self.vram[index],
            7 => self.oam[index],
            _ => unreachable!(),
        })
    }

    fn read_word(&self, address: u32) -> Option<u32> {
        let aligned = address & !3;
        let value = if (0x0800_0000..0x0e00_0000).contains(&aligned) {
            self.read_rom(ROM_BASE | (aligned & 0x01ff_ffff))?
        } else {
            u32::from(self.read_halfword(aligned)?)
                | (u32::from(self.read_halfword(aligned + 2)?) << 16)
        };
        Some(value.rotate_right((address & 3) * 8))
    }

    fn write_byte(&mut self, address: u32, value: u8) -> bool {
        let shift = (address & 1) * 8;
        match address >> 24 {
            2 | 3 => {
                let aligned = address & !1;
                let previous = self.read_halfword(aligned).unwrap();
                self.write_halfword(
                    aligned,
                    (previous & !(255 << shift)) | (u16::from(value) << shift),
                )
            }
            5 => self.write_halfword(address, u16::from(value) * 0x101),
            6 => {
                let offset = memory_index(address).unwrap().1 * 2;
                let object_start = if self.dispcnt & 7 >= 3 {
                    0x14000
                } else {
                    0x10000
                };
                offset >= object_start || self.write_halfword(address, u16::from(value) * 0x101)
            }
            7 => true, // Byte writes to OAM are ignored by the GBA.
            _ => false,
        }
    }

    fn read_byte(&self, address: u32) -> Option<u8> {
        let value = self.read_word(address & !3)?;
        Some((value >> ((address & 3) * 8)) as u8)
    }

    fn write_word(&mut self, address: u32, value: u32) -> bool {
        let aligned = address & !3;
        if aligned != DISPLAY_CONTROL && memory_index(aligned).is_none() {
            return false;
        }
        let low = self.write_halfword(aligned, value as u16);
        let high = self.write_halfword(aligned + 2, (value >> 16) as u16);
        low && high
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
        for pair in output.chunks_exact_mut(2) {
            if self.green_swap != 0 {
                let green_change = (pair[0] ^ pair[1]) & 0x03e0;
                pair[0] ^= green_change;
                pair[1] ^= green_change;
            }
            pair[0] &= 0x7fff;
            pair[1] &= 0x7fff;
        }
        true
    }

    fn arm_operand(&self, instruction: u32, pc: u32) -> (u32, bool) {
        if instruction & (1 << 25) != 0 {
            let rotate = ((instruction >> 8) & 15) * 2;
            let value = (instruction & 255).rotate_right(rotate);
            return (
                value,
                if rotate == 0 {
                    self.flags.carry
                } else {
                    value >> 31 != 0
                },
            );
        }
        let rm = (instruction & 15) as usize;
        let by_register = instruction & 16 != 0;
        let value = if rm == 15 {
            pc + if by_register { 4 } else { 0 }
        } else {
            self.registers[rm]
        };
        let amount = if by_register {
            let rs = ((instruction >> 8) & 15) as usize;
            (if rs == 15 { pc } else { self.registers[rs] }) & 255
        } else {
            (instruction >> 7) & 31
        };
        let kind = (instruction >> 5) & 3;
        if amount == 0 {
            if by_register || kind == 0 {
                return (value, self.flags.carry);
            }
            return match kind {
                1 => (0, value >> 31 != 0),
                2 => (((value as i32) >> 31) as u32, value >> 31 != 0),
                _ => (
                    (u32::from(self.flags.carry) << 31) | (value >> 1),
                    value & 1 != 0,
                ),
            };
        }
        match kind {
            0 if amount <= 32 => (
                value.checked_shl(amount).unwrap_or(0),
                (value >> (32 - amount)) & 1 != 0,
            ),
            1 if amount <= 32 => (
                value.checked_shr(amount).unwrap_or(0),
                (value >> (amount - 1)) & 1 != 0,
            ),
            2 => {
                let result = ((value as i32) >> amount.min(31)) as u32;
                (result, (value >> (amount - 1).min(31)) & 1 != 0)
            }
            3 => {
                let result = value.rotate_right(amount);
                (result, result >> 31 != 0)
            }
            _ => (0, false),
        }
    }

    fn register_bank(mode: u8) -> Option<usize> {
        match mode & 31 {
            0x10 | 0x1f => Some(0),
            0x11 => Some(1),
            0x12 => Some(2),
            0x13 => Some(3),
            0x17 => Some(4),
            0x1b => Some(5),
            _ => None,
        }
    }

    fn write_cpsr(&mut self, field: u32, value: u32) {
        if field & 8 != 0 {
            self.flags.negative = value & (1 << 31) != 0;
            self.flags.zero = value & (1 << 30) != 0;
            self.flags.carry = value & (1 << 29) != 0;
            self.flags.overflow = value & (1 << 28) != 0;
        }
        if field & 1 == 0 || self.cpsr_control & 31 == 0x10 {
            return;
        }
        let new = value as u8;
        let Some(target) = Self::register_bank(new) else {
            return;
        };
        let old = Self::register_bank(self.cpsr_control).unwrap();
        if (old == 1) != (target == 1) {
            self.registers[8..13].swap_with_slice(&mut self.fiq_registers);
        }
        if old != target {
            self.banked_sp_lr[old].copy_from_slice(&self.registers[13..15]);
            self.registers[13..15].copy_from_slice(&self.banked_sp_lr[target]);
        }
        self.cpsr_control = (new & !0x20) | (self.cpsr_control & 0x20);
    }

    pub fn step(&mut self) -> Result<(), UnsupportedInstruction> {
        let address = self.registers[15];
        if self.thumb {
            return self.step_thumb(address);
        }
        let instruction = self.read_word(address).ok_or(UnsupportedInstruction {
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
        let msr = instruction & 0x0fb0_fff0 == 0x0120_f000;
        let msr_immediate = instruction & 0x0fb0_f000 == 0x0320_f000;
        if (msr || msr_immediate) && instruction & (1 << 22) == 0 {
            let value = if msr_immediate {
                (instruction & 255).rotate_right(((instruction >> 8) & 15) * 2)
            } else {
                let rm = (instruction & 15) as usize;
                if rm == 15 {
                    pipeline_pc
                } else {
                    self.registers[rm]
                }
            };
            self.write_cpsr((instruction >> 16) & 15, value);
            self.registers[15] = next;
            return Ok(());
        }
        let mut new_pc = next;
        match instruction & 0x0e00_0000 {
            0x0e00_0000 if instruction & 0x01ff_ffff == 0x0101_0000 => {
                self.register_ram_reset();
            }
            // B and BL use the address of the instruction plus eight bytes.
            0x0a00_0000 => {
                let offset = ((instruction << 8) as i32) >> 6;
                if instruction & (1 << 24) != 0 {
                    self.registers[14] = next;
                }
                new_pc = pipeline_pc.wrapping_add_signed(offset);
            }
            // ARM data processing with an immediate or shifted register operand.
            0x0200_0000 | 0 if instruction & (1 << 25) != 0 || instruction & 0x90 != 0x90 => {
                let operation = (instruction >> 21) & 15;
                let set_flags = instruction & (1 << 20) != 0;
                let compare = (8..=11).contains(&operation);
                if compare && !set_flags || rd == 15 && set_flags && !compare {
                    return Err(unsupported);
                }
                let (operand, carry) = self.arm_operand(instruction, pipeline_pc);
                let lhs = if rn == 15 && instruction & (1 << 25) == 0 && instruction & 16 != 0 {
                    pipeline_pc + 4
                } else {
                    base
                };
                let result = match operation {
                    0 | 8 => lhs & operand,
                    1 | 9 => lhs ^ operand,
                    2 | 10 if set_flags => self.flags.arithmetic(lhs, operand, true),
                    3 if set_flags => self.flags.arithmetic(operand, lhs, true),
                    4 | 11 if set_flags => self.flags.arithmetic(lhs, operand, false),
                    2 => lhs.wrapping_sub(operand),
                    3 => operand.wrapping_sub(lhs),
                    4 => lhs.wrapping_add(operand),
                    5..=7 => {
                        let (lhs, rhs) = if operation == 7 {
                            (operand, lhs)
                        } else {
                            (lhs, operand)
                        };
                        let carry_in = u32::from(self.flags.carry);
                        let subtract = operation != 5;
                        let rhs_wide = if subtract { !rhs } else { rhs };
                        let wide = u64::from(lhs) + u64::from(rhs_wide) + u64::from(carry_in);
                        let result = wide as u32;
                        if set_flags {
                            self.flags.carry = wide >> 32 != 0;
                            self.flags.overflow =
                                (lhs ^ result) & (rhs_wide ^ result) & 0x8000_0000 != 0;
                            self.flags.set_result(result);
                        }
                        result
                    }
                    12 => lhs | operand,
                    13 => operand,
                    14 => lhs & !operand,
                    15 => !operand,
                    _ => return Err(unsupported),
                };
                if set_flags && matches!(operation, 0 | 1 | 8 | 9 | 12..=15) {
                    self.flags.set_result(result);
                    self.flags.carry = carry;
                }
                if !compare {
                    if rd == 15 {
                        new_pc = result & !3;
                    } else {
                        self.registers[rd] = result;
                    }
                }
            }
            // Immediate-offset ARM word transfer (pre/post-indexed).
            0x0400_0000 if instruction & (1 << 22) == 0 => {
                let offset = instruction & 0xfff;
                let adjusted = if instruction & (1 << 23) != 0 {
                    base.wrapping_add(offset)
                } else {
                    base.wrapping_sub(offset)
                };
                let pre_indexed = instruction & (1 << 24) != 0;
                let writeback = !pre_indexed || instruction & (1 << 21) != 0;
                let location = if pre_indexed { adjusted } else { base };
                if writeback && rn == 15 {
                    return Err(unsupported);
                }
                if instruction & (1 << 20) != 0 {
                    let value = self.read_word(location).ok_or(unsupported)?;
                    if writeback && rn != rd {
                        self.registers[rn] = adjusted;
                    }
                    if rd == 15 {
                        new_pc = value & !3;
                    } else {
                        self.registers[rd] = value;
                    }
                } else {
                    let value = if rd == 15 {
                        pipeline_pc.wrapping_add(4)
                    } else {
                        self.registers[rd]
                    };
                    if !self.write_word(location, value) {
                        return Err(unsupported);
                    }
                    if writeback {
                        self.registers[rn] = adjusted;
                    }
                }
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

    /// The BIOS service clears only the requested memory regions. The
    /// serial and audio reset flags have no state to reset in this core yet.
    fn register_ram_reset(&mut self) {
        let regions = self.registers[0];
        self.dispcnt = 0x0080;
        if regions & 1 != 0 {
            self.ewram.fill(0);
        }
        if regions & 2 != 0 {
            self.iwram[..(0x8000 - 0x200) / 2].fill(0);
        }
        if regions & 4 != 0 {
            self.palette.fill(0);
        }
        if regions & 8 != 0 {
            self.vram.fill(0);
        }
        if regions & 16 != 0 {
            self.oam.fill(0);
        }
    }

    fn exchange(&mut self, target: u32) {
        self.thumb = target & 1 != 0;
        self.registers[15] = target & if self.thumb { !1 } else { !3 };
    }

    fn step_thumb(&mut self, address: u32) -> Result<(), UnsupportedInstruction> {
        let word = self.read_word(address & !3).ok_or(UnsupportedInstruction {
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
            0x0000..=0x17ff => {
                let rd = (opcode & 7) as usize;
                let rs = (opcode >> 3) & 7;
                let amount = (opcode >> 6) & 31;
                let kind = (opcode >> 11) & 3;
                let (result, carry) =
                    self.arm_operand(rs | (amount << 7) | (kind << 5), pipeline_pc);
                self.registers[rd] = result;
                self.flags.set_result(result);
                self.flags.carry = carry;
            }
            0x1800..=0x1fff => {
                let rd = (opcode & 7) as usize;
                let lhs = self.registers[((opcode >> 3) & 7) as usize];
                let rhs = (opcode >> 6) & 7;
                let rhs = if opcode & 0x400 == 0 {
                    self.registers[rhs as usize]
                } else {
                    rhs
                };
                self.registers[rd] = self.flags.arithmetic(lhs, rhs, opcode & 0x200 != 0);
            }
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
            0x4000..=0x43ff => {
                let rd = (opcode & 7) as usize;
                let lhs = self.registers[rd];
                let rhs = self.registers[((opcode >> 3) & 7) as usize];
                let operation = (opcode >> 6) & 15;
                let result = match operation {
                    0 | 8 => lhs & rhs,
                    1 => lhs ^ rhs,
                    9 => self.flags.arithmetic(0, rhs, true),
                    10 => self.flags.arithmetic(lhs, rhs, true),
                    11 => self.flags.arithmetic(lhs, rhs, false),
                    12 => lhs | rhs,
                    13 => lhs.wrapping_mul(rhs),
                    14 => lhs & !rhs,
                    15 => !rhs,
                    _ => return Err(unsupported),
                };
                self.flags.set_result(result);
                if !matches!(operation, 8 | 10 | 11) {
                    self.registers[rd] = result;
                }
            }
            0x4400..=0x46ff => {
                let rd = ((opcode & 7) | (opcode >> 4 & 8)) as usize;
                let rs = ((opcode >> 3) & 15) as usize;
                let lhs = if rd == 15 {
                    pipeline_pc
                } else {
                    self.registers[rd]
                };
                let rhs = if rs == 15 {
                    pipeline_pc
                } else {
                    self.registers[rs]
                };
                let result = match opcode >> 8 & 3 {
                    0 => lhs.wrapping_add(rhs),
                    1 => self.flags.arithmetic(lhs, rhs, true),
                    _ => rhs,
                };
                if opcode >> 8 & 3 != 1 {
                    if rd == 15 {
                        next = result & !1;
                    } else {
                        self.registers[rd] = result;
                    }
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
                self.registers[rd] = self.read_word(literal).ok_or(unsupported)?;
            }
            0x6000..=0x6fff | 0x9000..=0x9fff => {
                let rd = if opcode & 0xf000 == 0x9000 {
                    ((opcode >> 8) & 7) as usize
                } else {
                    (opcode & 7) as usize
                };
                let location = if opcode & 0xf000 == 0x9000 {
                    self.registers[13].wrapping_add((opcode & 255) * 4)
                } else {
                    self.registers[((opcode >> 3) & 7) as usize]
                        .wrapping_add(((opcode >> 6) & 31) * 4)
                };
                if opcode & 0x0800 != 0 {
                    self.registers[rd] = self.read_word(location).ok_or(unsupported)?;
                } else if !self.write_word(location, self.registers[rd]) {
                    return Err(unsupported);
                }
            }
            0x7000..=0x7fff => {
                let rd = (opcode & 7) as usize;
                let base = self.registers[((opcode >> 3) & 7) as usize];
                let address = base.wrapping_add((opcode >> 6) & 31);
                if opcode & 0x0800 != 0 {
                    self.registers[rd] = u32::from(self.read_byte(address).ok_or(unsupported)?);
                } else if !self.write_byte(address, self.registers[rd] as u8) {
                    return Err(unsupported);
                }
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
            0xa000..=0xafff => {
                let rd = ((opcode >> 8) & 7) as usize;
                let base = if opcode & 0x800 != 0 {
                    self.registers[13]
                } else {
                    pipeline_pc & !3
                };
                self.registers[rd] = base.wrapping_add((opcode & 255) * 4);
            }
            0xb000..=0xb0ff => {
                let offset = (opcode & 127) * 4;
                self.registers[13] = if opcode & 128 == 0 {
                    self.registers[13].wrapping_add(offset)
                } else {
                    self.registers[13].wrapping_sub(offset)
                };
            }
            0xb400..=0xb5ff | 0xbc00..=0xbdff => {
                let pop = opcode & 0x800 != 0;
                let include_link = opcode & 0x100 != 0;
                let list = opcode & 255;
                let count = list.count_ones() + u32::from(include_link);
                if count == 0 {
                    return Err(unsupported);
                }
                let sp = self.registers[13];
                let mut cursor = if pop { sp } else { sp.wrapping_sub(count * 4) };
                for index in 0..8 {
                    if list & (1 << index) == 0 {
                        continue;
                    }
                    if pop {
                        self.registers[index] = self.read_word(cursor).ok_or(unsupported)?;
                    } else if !self.write_word(cursor, self.registers[index]) {
                        return Err(unsupported);
                    }
                    cursor = cursor.wrapping_add(4);
                }
                if include_link {
                    if pop {
                        next = self.read_word(cursor).ok_or(unsupported)? & !1;
                    } else if !self.write_word(cursor, self.registers[14]) {
                        return Err(unsupported);
                    }
                }
                self.registers[13] = if pop {
                    sp.wrapping_add(count * 4)
                } else {
                    sp.wrapping_sub(count * 4)
                };
            }
            0xc000..=0xcfff => {
                let register = ((opcode >> 8) & 7) as usize;
                let list = opcode & 255;
                if list == 0 {
                    return Err(unsupported);
                }
                let load = opcode & 0x800 != 0;
                let mut address = self.registers[register];
                let end = address.wrapping_add(list.count_ones() * 4);
                let first = list.trailing_zeros() as usize;
                for index in first..8 {
                    if list & (1 << index) == 0 {
                        continue;
                    }
                    if load {
                        self.registers[index] = self.read_word(address & !3).ok_or(unsupported)?;
                    } else {
                        let value = if index == register && index != first {
                            end
                        } else {
                            self.registers[index]
                        };
                        if !self.write_word(address, value) {
                            return Err(unsupported);
                        }
                    }
                    address = address.wrapping_add(4);
                }
                if !load || list & (1 << register) == 0 {
                    self.registers[register] = end;
                }
            }
            0xd000..=0xddff => {
                if self.flags.condition((opcode >> 8) & 15) {
                    next = pipeline_pc.wrapping_add_signed(i32::from(opcode as i8) * 2);
                }
            }
            0xdf01 => self.register_ram_reset(),
            0xe000..=0xe7ff => {
                let displacement = ((opcode << 21) as i32) >> 20;
                next = pipeline_pc.wrapping_add_signed(displacement);
            }
            0xf000..=0xf7ff => {
                let displacement = ((opcode << 21) as i32) >> 9;
                self.registers[14] = pipeline_pc.wrapping_add_signed(displacement);
            }
            0xf800..=0xffff => {
                let target = self.registers[14].wrapping_add((opcode & 0x7ff) * 2);
                self.registers[14] = next | 1;
                next = target & !1;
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
        5 | 7 => offset & 0x3ff,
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
    fn startup_trampoline_preserves_stack_while_resetting_work_ram() {
        let mut rom = [0; 256];
        rom[0xb2] = 0x96;
        write_word(&mut rom, 0, 0xe59f_d010); // ldr sp, [pc, #16]
        write_word(&mut rom, 4, 0xe59f_3010); // ldr r3, [pc, #16]
        write_word(&mut rom, 8, 0xe1a0_e00f); // mov lr, pc
        write_word(&mut rom, 12, 0xe12f_ff13); // bx r3
        write_word(&mut rom, 16, 0xeaff_fffe);
        write_word(&mut rom, 24, 0x0300_7f00);
        write_word(&mut rom, 28, 0x0800_0021);
        write_word(&mut rom, 32, 0x2003_b500); // push {lr}; movs r0, #3
        write_word(&mut rom, 36, 0xbd00_df01); // swi 1; pop {pc}, stays Thumb on ARM7TDMI
        let mut gba = Gba::new(&rom).unwrap();
        assert!(gba.write_word(0x0200_0000, 0x1234_5678));
        assert!(gba.write_word(0x0300_0000, 0xaabb_ccdd));
        for _ in 0..8 {
            gba.step().unwrap();
        }
        assert_eq!(gba.program_counter(), 0x0800_0010);
        assert!(gba.thumb);
        assert_eq!(gba.registers[13], 0x0300_7f00);
        assert_eq!(gba.read_word(0x0200_0000), Some(0));
        assert_eq!(gba.read_word(0x0300_0000), Some(0));
        assert_eq!(gba.read_word(0x0300_7efc), Some(0x0800_0010));
        assert_eq!(gba.dispcnt, 0x0080);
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
