// MBC behavior adapted from mGBA src/gb/mbc.c.
// Copyright (c) 2013-2016 Jeffrey Pfau.
// SPDX-License-Identifier: MPL-2.0

extern crate alloc;
use alloc::{borrow::Cow, boxed::Box, vec};

#[derive(Clone, Copy)]
enum Mapper {
    Plain,
    Mbc1,
    Mbc5,
}

pub struct Cartridge<'rom> {
    rom: Cow<'rom, [u8]>,
    ram: Box<[u8]>,
    mapper: Mapper,
    rom_bank: u16,
    ram_bank: u8,
    ram_enabled: bool,
    banking_mode: bool,
    rom_id: u64,
}

impl<'rom> Cartridge<'rom> {
    pub fn new(rom: Cow<'rom, [u8]>) -> Result<Self, &'static str> {
        if rom.len() < 0x8000 || rom.len() > 8 * 1024 * 1024 || rom.len() % 0x4000 != 0 {
            return Err("Malformed Game Boy ROM size");
        }
        let mapper = match rom[0x147] {
            0 | 8 | 9 => Mapper::Plain,
            1..=3 => Mapper::Mbc1,
            0x19..=0x1b => Mapper::Mbc5,
            _ => return Err("Cartridge mapper is unsupported"),
        };
        let ram_size = match rom[0x149] {
            0 => 0,
            1 => 2048,
            2 => 8192,
            3 => 32768,
            4 => 131072,
            5 => 65536,
            _ => return Err("Invalid cartridge RAM size"),
        };
        let rom_id = rom.iter().fold(0xcbf29ce484222325u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
        Ok(Self {
            rom,
            ram: vec![0xff; ram_size].into_boxed_slice(),
            mapper,
            rom_bank: 1,
            ram_bank: 0,
            ram_enabled: matches!(mapper, Mapper::Plain),
            banking_mode: false,
            rom_id,
        })
    }

    pub fn rom_id(&self) -> u64 {
        self.rom_id
    }

    pub fn save_state(&self, output: &mut alloc::vec::Vec<u8>) {
        output.extend_from_slice(&self.rom_bank.to_le_bytes());
        output.push(self.ram_bank);
        output.push(u8::from(self.ram_enabled) | u8::from(self.banking_mode) << 1);
        output.extend_from_slice(&self.ram);
    }

    pub fn state_len(&self) -> usize {
        4 + self.ram.len()
    }

    pub fn restore_state(&mut self, bytes: &[u8]) {
        self.rom_bank = u16::from_le_bytes([bytes[0], bytes[1]]);
        self.ram_bank = bytes[2];
        self.ram_enabled = bytes[3] & 1 != 0;
        self.banking_mode = bytes[3] & 2 != 0;
        self.ram.copy_from_slice(&bytes[4..]);
    }

    pub fn read_rom(&self, address: u16) -> u8 {
        let bank = match (self.mapper, address < 0x4000, self.banking_mode) {
            (Mapper::Mbc1, true, true) => usize::from(self.ram_bank) << 5,
            (_, true, _) => 0,
            (Mapper::Mbc1, false, _) => {
                usize::from(self.rom_bank | (u16::from(self.ram_bank) << 5))
            }
            (_, false, _) => usize::from(self.rom_bank),
        };
        let bank = bank % (self.rom.len() / 0x4000);
        self.rom[bank * 0x4000 + (usize::from(address) & 0x3fff)]
    }

    pub fn control(&mut self, address: u16, value: u8) {
        match (self.mapper, address) {
            (Mapper::Plain, _) => {}
            (_, 0..=0x1fff) => self.ram_enabled = value & 15 == 10,
            (Mapper::Mbc1, 0x2000..=0x3fff) => self.rom_bank = u16::from((value & 31).max(1)),
            (Mapper::Mbc1, 0x4000..=0x5fff) => self.ram_bank = value & 3,
            (Mapper::Mbc1, 0x6000..=0x7fff) => self.banking_mode = value & 1 != 0,
            (Mapper::Mbc5, 0x2000..=0x2fff) => {
                self.rom_bank = (self.rom_bank & 0x100) | u16::from(value)
            }
            (Mapper::Mbc5, 0x3000..=0x3fff) => {
                self.rom_bank = (self.rom_bank & 0xff) | (u16::from(value & 1) << 8)
            }
            (Mapper::Mbc5, 0x4000..=0x5fff) => self.ram_bank = value & 15,
            _ => {}
        }
    }

    fn ram_index(&self, address: u16) -> Option<usize> {
        if !self.ram_enabled || self.ram.is_empty() {
            return None;
        }
        let bank = match self.mapper {
            Mapper::Plain => 0,
            Mapper::Mbc1 if !self.banking_mode => 0,
            _ => usize::from(self.ram_bank),
        };
        Some((bank * 0x2000 + (usize::from(address) & 0x1fff)) % self.ram.len())
    }

    pub fn read_ram(&self, address: u16) -> u8 {
        self.ram_index(address)
            .map_or(0xff, |index| self.ram[index])
    }

    pub fn write_ram(&mut self, address: u16, value: u8) {
        if let Some(index) = self.ram_index(address) {
            self.ram[index] = value;
        }
    }

    pub fn battery_ram(&self) -> &[u8] {
        if matches!(self.rom[0x147], 3 | 9 | 0x1b) {
            &self.ram
        } else {
            &[]
        }
    }

    pub fn restore_battery_ram(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() != self.battery_ram().len() {
            return false;
        }
        if !bytes.is_empty() {
            self.ram.copy_from_slice(bytes);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mbc1_switches_rom_and_battery_ram_banks() {
        let mut rom = vec![0; 64 * 0x4000];
        for (bank, bytes) in rom.chunks_exact_mut(0x4000).enumerate() {
            bytes[0] = bank as u8;
        }
        rom[0x147] = 3;
        rom[0x149] = 3;
        let mut cart = Cartridge::new(Cow::Borrowed(&rom)).unwrap();
        cart.control(0x2000, 0);
        cart.control(0x4000, 1);
        assert_eq!(cart.read_rom(0x4000), 33);
        assert_eq!(cart.read_rom(0), 0);
        cart.control(0x6000, 1);
        assert_eq!(cart.read_rom(0), 32);
        cart.control(0, 10);
        cart.write_ram(0xa000, 0x42);
        cart.control(0x4000, 0);
        assert_eq!(cart.read_ram(0xa000), 0xff);
        assert_eq!(cart.battery_ram()[0x2000], 0x42);
    }
}
