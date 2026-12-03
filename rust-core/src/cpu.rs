// Derived from mGBA src/sm83/isa-sm83.c.
// Copyright (c) 2013-2016 Jeffrey Pfau.
// SPDX-License-Identifier: MPL-2.0

use crate::sm83::{Alu, Flags, accumulator, prefixed};

/// Each access consumes one SM83 machine cycle.
pub trait Bus {
    fn read(&mut self, address: u16) -> u8;
    fn write(&mut self, address: u16, value: u8);
    fn idle(&mut self);

    /// Enabled and requested interrupt lines, without consuming a cycle.
    fn pending_interrupts(&self) -> u8;
    fn acknowledge_interrupt(&mut self, line: u8);
    fn stop(&mut self) -> bool {
        true
    }
    fn stop_wake_requested(&self) -> bool {
        false
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cpu {
    pub pc: u16,
    pub sp: u16,
    pub flags: Flags,
    /// B, C, D, E, H, L, unused, A in opcode register order.
    registers: [u8; 8],
    ime: bool,
    enable_ime_after_next_instruction: bool,
    halted: bool,
    stopped: bool,
    halt_bug: bool,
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
    /// Register values left by the DMG boot ROM at the cartridge entry point.
    pub fn dmg_after_boot() -> Self {
        Self {
            pc: 0x100,
            sp: 0xfffe,
            flags: Flags::from_register(0xb0),
            registers: [0, 0x13, 0, 0xd8, 1, 0x4d, 0, 1],
            ..Self::default()
        }
    }

    pub fn cgb_after_boot() -> Self {
        Self {
            pc: 0x100,
            sp: 0xfffe,
            flags: Flags::from_register(0x80),
            registers: [0, 0, 0xff, 0x56, 0, 0x0d, 0, 0x11],
            ..Self::default()
        }
    }

    pub(crate) fn snapshot(&self) -> [u8; 14] {
        let [pc_low, pc_high] = self.pc.to_le_bytes();
        let [sp_low, sp_high] = self.sp.to_le_bytes();
        let mut bytes = [
            pc_low,
            pc_high,
            sp_low,
            sp_high,
            self.flags.register(),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ];
        bytes[5..13].copy_from_slice(&self.registers);
        bytes[13] = u8::from(self.ime)
            | u8::from(self.enable_ime_after_next_instruction) << 1
            | u8::from(self.halted) << 2
            | u8::from(self.halt_bug) << 3
            | u8::from(self.stopped) << 4;
        bytes
    }

    pub(crate) fn from_snapshot(bytes: [u8; 14]) -> Self {
        let control = bytes[13];
        Self {
            pc: u16::from_le_bytes([bytes[0], bytes[1]]),
            sp: u16::from_le_bytes([bytes[2], bytes[3]]),
            flags: Flags::from_register(bytes[4]),
            registers: bytes[5..13].try_into().unwrap(),
            ime: control & 1 != 0,
            enable_ime_after_next_instruction: control & 2 != 0,
            halted: control & 4 != 0,
            halt_bug: control & 8 != 0,
            stopped: control & 16 != 0,
        }
    }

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

    fn push(&mut self, bus: &mut impl Bus, value: u16) {
        for byte in value.to_be_bytes() {
            self.sp = self.sp.wrapping_sub(1);
            bus.write(self.sp, byte);
        }
    }

    fn pop(&mut self, bus: &mut impl Bus) -> u16 {
        let low = bus.read(self.sp);
        self.sp = self.sp.wrapping_add(1);
        let high = bus.read(self.sp);
        self.sp = self.sp.wrapping_add(1);
        u16::from_le_bytes([low, high])
    }

    pub fn step(&mut self, bus: &mut impl Bus) -> Result<(), UnsupportedOpcode> {
        if self.stopped {
            if !bus.stop_wake_requested() {
                return Ok(());
            }
            self.stopped = false;
        }
        let pending = bus.pending_interrupts() & 0x1f;
        if pending != 0 {
            self.halted = false;
            if self.ime {
                let line = pending.trailing_zeros() as u8;
                self.ime = false;
                self.halt_bug = false;
                self.enable_ime_after_next_instruction = false;
                bus.idle();
                bus.idle();
                self.push(bus, self.pc);
                bus.acknowledge_interrupt(line);
                bus.idle();
                self.pc = 0x40 + 8 * u16::from(line);
                return Ok(());
            }
        }
        if self.halted {
            bus.idle();
            return Ok(());
        }

        let address = self.pc;
        let opcode = if core::mem::take(&mut self.halt_bug) {
            bus.read(address)
        } else {
            self.fetch(bus)
        };
        let enable_ime = core::mem::take(&mut self.enable_ime_after_next_instruction);
        let src = usize::from(opcode & 7);
        let dest = usize::from((opcode >> 3) & 7);
        match opcode {
            0x00 => {}
            0x10 => {
                self.fetch(bus);
                self.stopped = bus.stop();
            }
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
            0x03 | 0x0b | 0x13 | 0x1b | 0x23 | 0x2b | 0x33 | 0x3b => {
                let pair = usize::from(opcode >> 4) * 2;
                let value = if pair == 6 {
                    self.sp
                } else {
                    u16::from_be_bytes([self.registers[pair], self.registers[pair + 1]])
                };
                let next = if opcode & 8 == 0 {
                    value.wrapping_add(1)
                } else {
                    value.wrapping_sub(1)
                };
                bus.idle();
                if pair == 6 {
                    self.sp = next;
                } else {
                    [self.registers[pair], self.registers[pair + 1]] = next.to_be_bytes();
                }
            }
            0x04 | 0x05 | 0x0c | 0x0d | 0x14 | 0x15 | 0x1c | 0x1d | 0x24 | 0x25 | 0x2c | 0x2d
            | 0x34 | 0x35 | 0x3c | 0x3d => {
                let old = self.read_operand(bus, dest);
                let operation = if opcode & 1 == 0 {
                    Alu::Add
                } else {
                    Alu::Subtract
                };
                let (value, flags) = accumulator(operation, old, 1, self.flags);
                self.flags = Flags::from_register(
                    (flags.register() & 0xe0) | (self.flags.register() & 0x10),
                );
                self.write_operand(bus, dest, value);
            }
            0x07 | 0x0f | 0x17 | 0x1f => {
                let (value, flags) = prefixed(opcode & 0x18, self.registers[7], self.flags);
                self.registers[7] = value;
                self.flags = Flags::from_register(flags.register() & 0x10);
            }
            0x09 | 0x19 | 0x29 | 0x39 => {
                let pair = usize::from(opcode >> 4) * 2;
                let lhs = self.hl();
                let rhs = if pair == 6 {
                    self.sp
                } else {
                    u16::from_be_bytes([self.registers[pair], self.registers[pair + 1]])
                };
                let (sum, carry) = lhs.overflowing_add(rhs);
                let half = (lhs & 0xfff) + (rhs & 0xfff) > 0xfff;
                bus.idle();
                [self.registers[4], self.registers[5]] = sum.to_be_bytes();
                self.flags = Flags::from_register(
                    (self.flags.register() & 0x80) | (u8::from(half) << 5) | (u8::from(carry) << 4),
                );
            }
            0x27 => {
                let flags = self.flags.register();
                let subtract = flags & 0x40 != 0;
                let mut carry = flags & 0x10 != 0;
                let mut a = self.registers[7];
                if subtract {
                    if carry {
                        a = a.wrapping_sub(0x60);
                    }
                    if flags & 0x20 != 0 {
                        a = a.wrapping_sub(6);
                    }
                } else {
                    carry |= a > 0x99;
                    if flags & 0x20 != 0 || a & 15 > 9 {
                        a = a.wrapping_add(6);
                    }
                    if carry {
                        a = a.wrapping_add(0x60);
                    }
                }
                self.registers[7] = a;
                self.flags = Flags::from_register(
                    (u8::from(a == 0) << 7) | (flags & 0x40) | (u8::from(carry) << 4),
                );
            }
            0x2f => {
                self.registers[7] = !self.registers[7];
                self.flags = Flags::from_register(self.flags.register() | 0x60);
            }
            0x37 => self.flags = Flags::from_register((self.flags.register() & 0x80) | 0x10),
            0x3f => self.flags = Flags::from_register((self.flags.register() ^ 0x10) & 0x90),
            0x02 | 0x0a | 0x12 | 0x1a | 0x22 | 0x2a | 0x32 | 0x3a => {
                let pair = usize::from((opcode >> 4).min(2)) * 2;
                let address = u16::from_be_bytes([self.registers[pair], self.registers[pair + 1]]);
                if opcode & 8 == 0 {
                    bus.write(address, self.registers[7]);
                } else {
                    self.registers[7] = bus.read(address);
                }
                if opcode & 0x20 != 0 {
                    let next = if opcode & 0x10 == 0 {
                        address.wrapping_add(1)
                    } else {
                        address.wrapping_sub(1)
                    };
                    [self.registers[4], self.registers[5]] = next.to_be_bytes();
                }
            }
            0x08 => {
                let address = self.fetch_address(bus);
                let [low, high] = self.sp.to_le_bytes();
                bus.write(address, low);
                bus.write(address.wrapping_add(1), high);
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
            0x76 => {
                if !self.ime && bus.pending_interrupts() & 0x1f != 0 {
                    self.halt_bug = true;
                } else {
                    self.halted = true;
                }
            }
            0x80..=0xbf => {
                let value = self.read_operand(bus, src);
                self.alu(dest, value);
            }
            0xc0 | 0xc8 | 0xc9 | 0xd0 | 0xd8 | 0xd9 => {
                let conditional = opcode & 1 == 0;
                if conditional {
                    bus.idle();
                }
                if !conditional || self.condition((opcode >> 3) & 3) {
                    self.pc = self.pop(bus);
                    bus.idle();
                    if opcode == 0xd9 {
                        self.ime = true;
                    }
                }
            }
            0xc1 | 0xd1 | 0xe1 | 0xf1 => {
                let pair = usize::from((opcode >> 4) & 3);
                let [high, low] = self.pop(bus).to_be_bytes();
                if pair == 3 {
                    self.registers[7] = high;
                    self.flags = Flags::from_register(low);
                } else {
                    self.registers[pair * 2] = high;
                    self.registers[pair * 2 + 1] = low;
                }
            }
            0xc2 | 0xc3 | 0xca | 0xd2 | 0xda => {
                let target = self.fetch_address(bus);
                if opcode == 0xc3 || self.condition((opcode >> 3) & 3) {
                    bus.idle();
                    self.pc = target;
                }
            }
            0xc4 | 0xcc | 0xcd | 0xd4 | 0xdc => {
                let target = self.fetch_address(bus);
                if opcode == 0xcd || self.condition((opcode >> 3) & 3) {
                    bus.idle();
                    self.push(bus, self.pc);
                    self.pc = target;
                }
            }
            0xc5 | 0xd5 | 0xe5 | 0xf5 => {
                let pair = usize::from((opcode >> 4) & 3);
                let bytes = if pair == 3 {
                    [self.registers[7], self.flags.register()]
                } else {
                    [self.registers[pair * 2], self.registers[pair * 2 + 1]]
                };
                bus.idle();
                self.push(bus, u16::from_be_bytes(bytes));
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
            0xc7 | 0xcf | 0xd7 | 0xdf | 0xe7 | 0xef | 0xf7 | 0xff => {
                bus.idle();
                self.push(bus, self.pc);
                self.pc = u16::from(opcode & 0x38);
            }
            0xe0 | 0xe2 | 0xea | 0xf0 | 0xf2 | 0xfa => {
                let address = match opcode & 0x0f {
                    0 => 0xff00 | u16::from(self.fetch(bus)),
                    2 => 0xff00 | u16::from(self.registers[1]),
                    _ => self.fetch_address(bus),
                };
                if opcode & 0x10 == 0 {
                    bus.write(address, self.registers[7]);
                } else {
                    self.registers[7] = bus.read(address);
                }
            }
            0xe8 | 0xf8 => {
                let offset = self.fetch(bus);
                let (_, flags) = accumulator(Alu::Add, self.sp as u8, offset, self.flags);
                self.flags = Flags::from_register(flags.register() & 0x30);
                let sum = self.sp.wrapping_add_signed(i16::from(offset as i8));
                bus.idle();
                if opcode == 0xe8 {
                    bus.idle();
                    self.sp = sum;
                } else {
                    [self.registers[4], self.registers[5]] = sum.to_be_bytes();
                }
            }
            0xe9 => self.pc = self.hl(),
            0xf9 => {
                bus.idle();
                self.sp = self.hl();
            }
            0xf3 => self.ime = false,
            0xfb => self.enable_ime_after_next_instruction = !self.ime && !enable_ime,
            _ => return Err(UnsupportedOpcode { address, opcode }),
        }
        if enable_ime && opcode != 0xf3 {
            self.ime = true;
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
        pending: u8,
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
        fn pending_interrupts(&self) -> u8 {
            self.pending
        }
        fn acknowledge_interrupt(&mut self, line: u8) {
            self.pending &= !(1 << line);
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

    #[test]
    fn call_and_return_use_hardware_stack_order() {
        let mut bus = TestBus::default();
        bus.bytes[..5].copy_from_slice(&[0xcd, 4, 0, 0, 0xc9]);
        let mut cpu = Cpu {
            sp: 16,
            ..Cpu::default()
        };
        cpu.step(&mut bus).unwrap();
        assert_eq!((cpu.pc, cpu.sp), (4, 14));
        assert_eq!(
            bus.accesses,
            [('r', 0), ('r', 1), ('r', 2), ('i', 0), ('w', 15), ('w', 14)]
        );
        assert_eq!(&bus.bytes[14..], &[3, 0]);
        bus.accesses.clear();
        cpu.step(&mut bus).unwrap();
        assert_eq!((cpu.pc, cpu.sp), (3, 16));
        assert_eq!(bus.accesses, [('r', 4), ('r', 14), ('r', 15), ('i', 0)]);
    }

    #[test]
    fn ei_delays_interrupt_until_after_the_next_instruction() {
        let mut bus = TestBus {
            pending: 0b10100,
            ..TestBus::default()
        };
        bus.bytes[0] = 0xfb;
        let mut cpu = Cpu {
            sp: 16,
            ..Cpu::default()
        };
        cpu.step(&mut bus).unwrap();
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.pc, 2);
        bus.accesses.clear();
        cpu.step(&mut bus).unwrap();
        assert_eq!((cpu.pc, bus.pending), (0x50, 0b10000));
        assert_eq!(&bus.bytes[14..], &[2, 0]);
        assert_eq!(
            bus.accesses,
            [('i', 0), ('i', 0), ('w', 15), ('w', 14), ('i', 0)]
        );
    }

    #[test]
    fn halt_bug_reuses_opcode_address_for_immediate_operand() {
        let mut bus = TestBus {
            pending: 1,
            ..TestBus::default()
        };
        bus.bytes[..3].copy_from_slice(&[0x76, 0x3e, 0x42]);
        let mut cpu = Cpu::default();
        cpu.step(&mut bus).unwrap();
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.registers[7], 0x3e);
        assert_eq!(cpu.pc, 2);
    }

    #[test]
    fn hl_post_increment_and_decrement_use_address_before_change() {
        let mut bus = TestBus::default();
        bus.bytes[..7].copy_from_slice(&[0x21, 0x0a, 0, 0x3e, 0x42, 0x22, 0x3a]);
        bus.bytes[11] = 0x61;
        let mut cpu = Cpu::default();
        for _ in 0..4 {
            cpu.step(&mut bus).unwrap();
        }
        assert_eq!(bus.bytes[10], 0x42);
        assert_eq!(cpu.registers[7], 0x61);
        assert_eq!(cpu.hl(), 10);
    }
}
