// Derived from mGBA src/sm83/isa-sm83.c.
// Copyright (c) 2013-2016 Jeffrey Pfau.
// SPDX-License-Identifier: MPL-2.0

const ZERO: u8 = 0x80;
const SUBTRACT: u8 = 0x40;
const HALF_CARRY: u8 = 0x20;
const CARRY: u8 = 0x10;

fn flag(condition: bool, mask: u8) -> u8 {
    if condition { mask } else { 0 }
}

/// The four architecturally visible status flags, stored as the F register.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Flags(u8);

impl Flags {
    pub fn from_register(value: u8) -> Self {
        Self(value & 0xf0)
    }

    pub fn register(self) -> u8 {
        self.0
    }

    fn carry(self) -> bool {
        self.0 & CARRY != 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Alu {
    Add,
    AddCarry,
    Subtract,
    SubtractCarry,
    And,
    Xor,
    Or,
    Compare,
}

/// Execute an SM83 accumulator operation. CP updates flags and preserves A.
pub fn accumulator(op: Alu, a: u8, operand: u8, flags: Flags) -> (u8, Flags) {
    let carry = u8::from(matches!(op, Alu::AddCarry | Alu::SubtractCarry) && flags.carry());
    let (value, extra_flags) = match op {
        Alu::Add | Alu::AddCarry => {
            let wide = u16::from(a) + u16::from(operand) + u16::from(carry);
            let half = (a & 15) + (operand & 15) + carry > 15;
            (wide as u8, flag(half, HALF_CARRY) | flag(wide > 255, CARRY))
        }
        Alu::Subtract | Alu::SubtractCarry | Alu::Compare => {
            let half = (a & 15) < (operand & 15) + carry;
            let borrow = u16::from(a) < u16::from(operand) + u16::from(carry);
            let value = a.wrapping_sub(operand).wrapping_sub(carry);
            (
                value,
                SUBTRACT | flag(half, HALF_CARRY) | flag(borrow, CARRY),
            )
        }
        Alu::And => (a & operand, HALF_CARRY),
        Alu::Xor => (a ^ operand, 0),
        Alu::Or => (a | operand, 0),
    };
    (
        if op == Alu::Compare { a } else { value },
        Flags(extra_flags | flag(value == 0, ZERO)),
    )
}

/// The data and flag effects of a CB-prefixed instruction. The CPU supplies
/// the selected register or memory byte and handles bus cycles and writeback.
pub fn prefixed(opcode: u8, value: u8, flags: Flags) -> (u8, Flags) {
    let operation = (opcode >> 3) & 7;
    let bit = 1 << operation;
    match opcode >> 6 {
        0 => {
            let old_carry = u8::from(flags.carry());
            let (result, carry) = match operation {
                0 => (value.rotate_left(1), value & 0x80 != 0),
                1 => (value.rotate_right(1), value & 1 != 0),
                2 => ((value << 1) | old_carry, value & 0x80 != 0),
                3 => ((value >> 1) | (old_carry << 7), value & 1 != 0),
                4 => (value << 1, value & 0x80 != 0),
                5 => ((value >> 1) | (value & 0x80), value & 1 != 0),
                6 => (value.rotate_left(4), false),
                _ => (value >> 1, value & 1 != 0),
            };
            (result, Flags(flag(result == 0, ZERO) | flag(carry, CARRY)))
        }
        1 => (
            value,
            Flags((flags.0 & CARRY) | HALF_CARRY | flag(value & bit == 0, ZERO)),
        ),
        2 => (value & !bit, flags),
        _ => (value | bit, flags),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carry_and_borrow_cross_nibble_and_byte_boundaries() {
        let carry = Flags::from_register(0x1f);
        assert_eq!(carry.register(), 0x10);
        assert_eq!(accumulator(Alu::AddCarry, 0xff, 0, carry), (0, Flags(0xb0)));
        assert_eq!(
            accumulator(Alu::SubtractCarry, 0, 0xff, carry),
            (0, Flags(0xf0))
        );
        assert_eq!(
            accumulator(Alu::Compare, 0x10, 1, carry),
            (0x10, Flags(0x60))
        );
        assert_eq!(accumulator(Alu::And, 0x10, 1, carry), (0, Flags(0xa0)));
    }

    #[test]
    fn cb_bit_preserves_carry_and_set_reset_preserve_all_flags() {
        assert_eq!(prefixed(0x46, 0, Flags(0xd0)), (0, Flags(0xb0)));
        assert_eq!(prefixed(0xc6, 0, Flags(0xf0)), (1, Flags(0xf0)));
        assert_eq!(prefixed(0x86, 1, Flags(0xf0)), (0, Flags(0xf0)));
        assert_eq!(prefixed(0x2e, 0x81, Flags(0)), (0xc0, Flags(0x10)));
        assert_eq!(prefixed(0x1e, 1, Flags(0)), (0, Flags(0x90)));
    }
}
