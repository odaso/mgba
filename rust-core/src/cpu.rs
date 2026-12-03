// Derived from mGBA src/sm83/isa-sm83.c.
// Copyright (c) 2013-2016 Jeffrey Pfau.
// SPDX-License-Identifier: MPL-2.0

use crate::sm83::{Alu, Flags, accumulator, prefixed};

/// Each access consumes one SM83 machine cycle.
pub trait Bus {
    fn read(&mut self, address: u16) -> u8;
    fn write(&mut self, address: u16, value: u8);
    fn idle(&mut self);
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cpu {
    pub pc: u16,
    pub sp: u16,
    pub flags: Flags,
    /// B, C, D, E, H, L, unused, A in opcode register order.
    registers: [u8; 8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnsupportedOpcode {
    pub address: u16,
    pub opcode: u8,
}

const ALU_OPERATIONS: [Alu; 8] = [
    Alu::Add,
    Alu::AddCarry,
    Alu::Subtract,
    Alu::SubtractCarry,
    Alu::And,
    Alu::Xor,
    Alu::Or,
    Alu::Compare,
];

impl Cpu {
    fn hl(&self) -> u16 {
        u16::from_be_bytes([self.registers[4], self.registers[5]])
    }

    fn fetch(&mut self, bus: &mut impl Bus) -> u8 {
        let value = bus.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        value
    }

    fn fetch_address(&mut self, bus: &mut impl Bus) -> u16 {
        u16::from_le_bytes([self.fetch(bus), self.fetch(bus)])
    }

    fn read_operand(&self, bus: &mut impl Bus, index: usize) -> u8 {
        if index == 6 {
            bus.read(self.hl())
        } else {
            self.registers[index]
        }
    }

    fn write_operand(&mut self, bus: &mut impl Bus, index: usize, value: u8) {
        if index == 6 {
            bus.write(self.hl(), value);
        } else {
            self.registers[index] = value;
        }
    }

    fn alu(&mut self, index: usize, value: u8) {
        (self.registers[7], self.flags) =
            accumulator(ALU_OPERATIONS[index], self.registers[7], value, self.flags);
    }

    fn condition(&self, code: u8) -> bool {
        let mask = if code & 2 == 0 { 0x80 } else { 0x10 };
        (self.flags.register() & mask != 0) == (code & 1 != 0)
    }

    pub fn step(&mut self, bus: &mut impl Bus) -> Result<(), UnsupportedOpcode> {
        let address = self.pc;
        let opcode = self.fetch(bus);
        let src = usize::from(opcode & 7);
        let dest = usize::from((opcode >> 3) & 7);
        match opcode {
            0x00 => {}
            0x01 | 0x11 | 0x21 | 0x31 => {
                let [high, low] = self.fetch_address(bus).to_be_bytes();
                let pair = usize::from(opcode >> 4);
                if pair == 3 {
                    self.sp = u16::from_be_bytes([high, low]);
                } else {
                    self.registers[pair * 2] = high;
                    self.registers[pair * 2 + 1] = low;
                }
            }
            0x06 | 0x0e | 0x16 | 0x1e | 0x26 | 0x2e | 0x36 | 0x3e => {
                let value = self.fetch(bus);
                self.write_operand(bus, dest, value);
            }
            0x18 | 0x20 | 0x28 | 0x30 | 0x38 => {
                let displacement = i16::from(self.fetch(bus) as i8);
                if opcode == 0x18 || self.condition((opcode >> 3) & 3) {
                    bus.idle();
                    self.pc = self.pc.wrapping_add_signed(displacement);
                }
            }
            0x40..=0x75 | 0x77..=0x7f => {
                let value = self.read_operand(bus, src);
                self.write_operand(bus, dest, value);
            }
            0x80..=0xbf => {
                let value = self.read_operand(bus, src);
                self.alu(dest, value);
            }
            0xc2 | 0xc3 | 0xca | 0xd2 | 0xda => {
                let target = self.fetch_address(bus);
                if opcode == 0xc3 || self.condition((opcode >> 3) & 3) {
                    bus.idle();
                    self.pc = target;
                }
            }
            0xc6 | 0xce | 0xd6 | 0xde | 0xe6 | 0xee | 0xf6 | 0xfe => {
                let value = self.fetch(bus);
                self.alu(dest, value);
            }
            0xcb => {
                let extended = self.fetch(bus);
                let index = usize::from(extended & 7);
                let value = self.read_operand(bus, index);
                let (value, flags) = prefixed(extended, value, self.flags);
                self.flags = flags;
                if extended >> 6 != 1 {
                    self.write_operand(bus, index, value);
                }
            }
            0xe9 => self.pc = self.hl(),
            _ => return Err(UnsupportedOpcode { address, opcode }),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    #[derive(Default)]
    struct TestBus {
        bytes: [u8; 16],
        accesses: Vec<(char, u16)>,
    }

    impl Bus for TestBus {
        fn read(&mut self, address: u16) -> u8 {
            self.accesses.push(('r', address));
            self.bytes[usize::from(address)]
        }
        fn write(&mut self, address: u16, value: u8) {
            self.accesses.push(('w', address));
            self.bytes[usize::from(address)] = value;
        }
        fn idle(&mut self) {
            self.accesses.push(('i', 0));
        }
    }

    #[test]
    fn cb_bit_memory_reads_without_writing_and_conditional_jump_idles_only_when_taken() {
        let mut bus = TestBus::default();
        bus.bytes[..7].copy_from_slice(&[0x21, 0x0a, 0x00, 0xcb, 0x46, 0x28, 0xfc]);
        let mut cpu = Cpu::default();
        cpu.step(&mut bus).unwrap();
        bus.accesses.clear();
        cpu.step(&mut bus).unwrap();
        assert_eq!(bus.accesses, [('r', 3), ('r', 4), ('r', 10)]);
        bus.accesses.clear();
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.pc, 3);
        assert_eq!(bus.accesses, [('r', 5), ('r', 6), ('i', 0)]);
        bus.bytes[10] = 1;
        cpu.step(&mut bus).unwrap();
        bus.accesses.clear();
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.pc, 7);
        assert_eq!(bus.accesses, [('r', 5), ('r', 6)]);
    }
}
