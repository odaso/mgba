// SPDX-License-Identifier: MPL-2.0

extern crate alloc;

use crate::cartridge::Cartridge;
use crate::cpu::{Bus, Cpu, UnsupportedOpcode};
use alloc::{borrow::Cow, vec::Vec};

pub const WIDTH: usize = 160;
pub const HEIGHT: usize = 144;
pub const ROM_SIZE: usize = 32 * 1024;

/// DMG machine with a frame snapshot renderer.
pub struct Dmg<'rom> {
    pub cpu: Cpu,
    bus: DmgBus<'rom>,
}

impl Dmg<'static> {
    pub fn new_owned(rom: Vec<u8>) -> Result<Self, &'static str> {
        Self::from_rom(Cow::Owned(rom))
    }
}

impl<'rom> Dmg<'rom> {
    pub fn new(rom: &'rom [u8]) -> Result<Self, &'static str> {
        Self::from_rom(Cow::Borrowed(rom))
    }

    fn from_rom(rom: Cow<'rom, [u8]>) -> Result<Self, &'static str> {
        let color = matches!(rom.get(0x143), Some(0x80 | 0xc0));
        let cartridge = Cartridge::new(rom)?;
        let mut io = [0; 128];
        io[0] = 0x30;
        io[0x40] = 0x91;
        io[0x47] = 0xfc;
        Ok(Self {
            cpu: if color {
                Cpu::cgb_after_boot()
            } else {
                Cpu::dmg_after_boot()
            },
            bus: DmgBus {
                cartridge,
                oam: [0; 160],
                divider: 0,
                timer_reload: 0,
                serial_ticks: 0,
                serial_output: None,
                buttons: 0,
                color,
                vram: [[0; 8192]; 2],
                wram: [[0; 4096]; 8],
                bg_palette: [0xff; 64],
                obj_palette: [0xff; 64],
                double_speed: false,
                hram: [0; 127],
                io,
                ie: 0,
                lcd_dot: 0,
                elapsed_dots: 0,
                stat_line: false,
                frame: [if color { 0x7fff } else { 255 }; WIDTH * HEIGHT],
                window_latched: false,
                window_line: 0,
            },
        })
    }

    pub fn step(&mut self) -> Result<(), UnsupportedOpcode> {
        self.cpu.step(&mut self.bus)
    }

    /// Advance one video interval, including when the LCD is disabled.
    pub fn run_frame(&mut self) -> Result<(), UnsupportedOpcode> {
        const DOTS: u32 = 456 * 154;
        while self.bus.elapsed_dots < DOTS {
            let before = self.bus.elapsed_dots;
            self.step()?;
            if before == self.bus.elapsed_dots {
                return Ok(()); // STOP waits for input.
            }
        }
        self.bus.elapsed_dots -= DOTS;
        Ok(())
    }

    pub fn take_serial_byte(&mut self) -> Option<u8> {
        self.bus.serial_output.take()
    }

    pub fn set_buttons(&mut self, buttons: u8) {
        let before = self.bus.joypad();
        self.bus.buttons = buttons;
        self.bus.update_joypad_interrupt(before);
    }

    pub fn battery_ram(&self) -> &[u8] {
        self.bus.cartridge.battery_ram()
    }

    pub fn restore_battery_ram(&mut self, bytes: &[u8]) -> bool {
        self.bus.cartridge.restore_battery_ram(bytes)
    }

    /// Capture CPU, memory, cartridge banking, device counters and the frame.
    pub fn save_state(&self) -> Vec<u8> {
        let bus = &self.bus;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"BRGB\x02");
        bytes.extend_from_slice(&bus.cartridge.rom_id().to_le_bytes());
        bytes.extend_from_slice(&self.cpu.snapshot());
        bytes.extend_from_slice(&bus.divider.to_le_bytes());
        bytes.extend_from_slice(&bus.serial_ticks.to_le_bytes());
        bytes.extend_from_slice(&bus.lcd_dot.to_le_bytes());
        bytes.extend_from_slice(&bus.elapsed_dots.to_le_bytes());
        bytes.push(bus.timer_reload);
        bytes.push(bus.ie);
        bytes.push(bus.buttons);
        bytes.push(bus.window_line as u8);
        bytes.push(
            u8::from(bus.double_speed)
                | u8::from(bus.stat_line) << 1
                | u8::from(bus.window_latched) << 2
                | u8::from(bus.serial_output.is_some()) << 3,
        );
        bytes.push(bus.serial_output.unwrap_or(0));
        for region in [
            &bus.oam[..],
            &bus.hram,
            &bus.io,
            &bus.bg_palette,
            &bus.obj_palette,
        ] {
            bytes.extend_from_slice(region);
        }
        for bank in &bus.vram {
            bytes.extend_from_slice(bank);
        }
        for bank in &bus.wram {
            bytes.extend_from_slice(bank);
        }
        for pixel in bus.frame {
            bytes.extend_from_slice(&pixel.to_le_bytes());
        }
        bus.cartridge.save_state(&mut bytes);
        let checksum = state_checksum(&bytes);
        bytes.extend_from_slice(&checksum.to_le_bytes());
        bytes
    }

    /// Reject an incompatible, truncated or damaged save before changing state.
    pub fn restore_state(&mut self, bytes: &[u8]) -> bool {
        const FIXED: usize =
            5 + 8 + 14 + 18 + 160 + 127 + 128 + 128 + 16384 + 32768 + WIDTH * HEIGHT * 2;
        let bus = &mut self.bus;
        if bytes.len() != FIXED + bus.cartridge.state_len() + 4
            || !bytes.starts_with(b"BRGB\x02")
            || bytes[5..13] != bus.cartridge.rom_id().to_le_bytes()
            || bytes[bytes.len() - 4..] != state_checksum(&bytes[..bytes.len() - 4]).to_le_bytes()
        {
            return false;
        }
        let mut bytes = &bytes[13..bytes.len() - 4];
        fn read<const N: usize>(bytes: &mut &[u8]) -> [u8; N] {
            let (head, tail) = bytes.split_at(N);
            *bytes = tail;
            head.try_into().unwrap()
        }
        let cpu = Cpu::from_snapshot(read(&mut bytes));
        let divider = u16::from_le_bytes(read(&mut bytes));
        let serial_ticks = u16::from_le_bytes(read(&mut bytes));
        let lcd_dot = u32::from_le_bytes(read(&mut bytes));
        let elapsed_dots = u32::from_le_bytes(read(&mut bytes));
        let [timer_reload, ie, buttons, window_line, control, serial] = read(&mut bytes);
        if serial_ticks > 4096
            || serial_ticks % 4 != 0
            || lcd_dot >= 456 * 154
            || lcd_dot % 2 != 0
            || timer_reload > 4
            || usize::from(window_line) > HEIGHT
        {
            return false;
        }
        self.cpu = cpu;
        bus.divider = divider;
        bus.serial_ticks = serial_ticks;
        bus.lcd_dot = lcd_dot;
        bus.elapsed_dots = elapsed_dots;
        bus.timer_reload = timer_reload;
        bus.ie = ie;
        bus.buttons = buttons;
        bus.window_line = usize::from(window_line);
        bus.double_speed = control & 1 != 0;
        bus.stat_line = control & 2 != 0;
        bus.window_latched = control & 4 != 0;
        bus.serial_output = (control & 8 != 0).then_some(serial);
        for region in [
            &mut bus.oam[..],
            &mut bus.hram,
            &mut bus.io,
            &mut bus.bg_palette,
            &mut bus.obj_palette,
        ] {
            let (region_bytes, tail) = bytes.split_at(region.len());
            region.copy_from_slice(region_bytes);
            bytes = tail;
        }
        for bank in &mut bus.vram {
            *bank = read(&mut bytes);
        }
        for bank in &mut bus.wram {
            *bank = read(&mut bytes);
        }
        for pixel in &mut bus.frame {
            *pixel = u16::from_le_bytes(read(&mut bytes));
        }
        bus.cartridge.restore_state(bytes);
        true
    }

    pub fn background(&self, frame: &mut [u8; WIDTH * HEIGHT]) {
        let lcd = &self.bus;
        let control = lcd.io[0x40];
        if control & 0x80 == 0 {
            frame.fill(255);
            return;
        }
        let mut window_y = 0;
        let mut shades = [0; WIDTH];
        for (y, row) in frame.chunks_exact_mut(WIDTH).enumerate() {
            if lcd.render_line(y, window_y, y >= usize::from(lcd.io[0x4a]), &mut shades) {
                window_y += 1;
            }
            for (pixel, shade) in row.iter_mut().zip(shades) {
                *pixel = shade as u8;
            }
        }
    }

    /// Latest scanline output. Registers are sampled at the end of Mode 3.
    pub fn is_color(&self) -> bool {
        self.bus.color
    }

    pub fn framebuffer(&self) -> &[u16; WIDTH * HEIGHT] {
        &self.bus.frame
    }
}

fn state_checksum(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c9dc5u32, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    })
}

fn shade(palette: u8, color: u8) -> u16 {
    u16::from(255 - ((palette >> (color * 2)) & 3) * 85)
}

fn cgb_color(palette: &[u8; 64], number: u8, color: u8) -> u16 {
    let index = usize::from(number * 8 + color * 2);
    u16::from_le_bytes([palette[index], palette[index + 1]]) & 0x7fff
}

struct DmgBus<'rom> {
    cartridge: Cartridge<'rom>,
    oam: [u8; 160],
    divider: u16,
    timer_reload: u8,
    serial_ticks: u16,
    serial_output: Option<u8>,
    buttons: u8,
    color: bool,
    vram: [[u8; 8192]; 2],
    wram: [[u8; 4096]; 8],
    bg_palette: [u8; 64],
    obj_palette: [u8; 64],
    double_speed: bool,
    hram: [u8; 127],
    io: [u8; 128],
    ie: u8,
    lcd_dot: u32,
    elapsed_dots: u32,
    stat_line: bool,
    frame: [u16; WIDTH * HEIGHT],
    window_latched: bool,
    window_line: usize,
}

impl DmgBus<'_> {
    fn render_line(
        &self,
        y: usize,
        window_y: usize,
        window_latched: bool,
        row: &mut [u16],
    ) -> bool {
        let lcd = self;
        let control = lcd.io[0x40];
        let object_limit = if control & 4 != 0 { 16 } else { 8 };
        let mut objects = [0; 10];
        let mut count = 0;
        if control & 2 != 0 {
            for (index, object) in lcd.oam.chunks_exact(4).enumerate() {
                let local_y = y as i16 + 16 - i16::from(object[0]);
                if (0..object_limit).contains(&local_y) {
                    objects[count] = index;
                    count += 1;
                    if count == objects.len() {
                        break;
                    }
                }
            }
            // Smaller X wins on DMG. Equal X keeps OAM order.
            for i in 1..if lcd.color && lcd.io[0x6c] & 1 == 0 {
                0
            } else {
                count
            } {
                let mut j = i;
                while j != 0 && lcd.oam[objects[j] * 4 + 1] < lcd.oam[objects[j - 1] * 4 + 1] {
                    objects.swap(j, j - 1);
                    j -= 1;
                }
            }
        }

        let window_x = i16::from(lcd.io[0x4b]) - 7;
        let window_active = control & 0x20 != 0
            && (lcd.color || control & 1 != 0)
            && window_latched
            && window_x < WIDTH as i16;
        for (x, pixel) in row.iter_mut().enumerate() {
            let x_signed = x as i16;
            let (background, bg_attr) = if control & 1 == 0 && !lcd.color {
                (0, 0)
            } else if window_active && x_signed >= window_x {
                lcd.background_pixel(
                    (x_signed - window_x) as usize,
                    window_y,
                    control & 0x40 != 0,
                )
            } else {
                lcd.background_pixel(
                    usize::from(lcd.io[0x43].wrapping_add(x as u8)),
                    usize::from(lcd.io[0x42].wrapping_add(y as u8)),
                    control & 8 != 0,
                )
            };
            *pixel = if lcd.color {
                cgb_color(&lcd.bg_palette, bg_attr & 7, background)
            } else {
                shade(lcd.io[0x47], background)
            };
            for &index in &objects[..count] {
                let [oy, ox, tile, attr] = lcd.oam[index * 4..index * 4 + 4].try_into().unwrap();
                let mut column = x_signed + 8 - i16::from(ox);
                if !(0..8).contains(&column) {
                    continue;
                }
                let mut line = y as i16 + 16 - i16::from(oy);
                if attr & 0x20 != 0 {
                    column = 7 - column;
                }
                if attr & 0x40 != 0 {
                    line = object_limit - 1 - line;
                }
                let tile = if object_limit == 16 {
                    tile & 0xfe
                } else {
                    tile
                };
                let color = lcd.tile_pixel(
                    if lcd.color {
                        usize::from(attr >> 3 & 1)
                    } else {
                        0
                    },
                    usize::from(tile) * 16,
                    line as usize,
                    column as usize,
                );
                if color == 0 {
                    continue;
                }
                let hidden = background != 0
                    && if lcd.color {
                        control & 1 != 0 && (attr | bg_attr) & 0x80 != 0
                    } else {
                        attr & 0x80 != 0
                    };
                if !hidden {
                    *pixel = if lcd.color {
                        cgb_color(&lcd.obj_palette, attr & 7, color)
                    } else {
                        shade(lcd.io[0x48 + usize::from(attr >> 4 & 1)], color)
                    };
                }
                break;
            }
        }
        window_active
    }

    fn tile_pixel(&self, bank: usize, base: usize, y: usize, x: usize) -> u8 {
        let plane = base + y * 2;
        let shift = 7 - x;
        ((self.vram[bank][plane] >> shift) & 1) | (((self.vram[bank][plane + 1] >> shift) & 1) << 1)
    }

    fn background_pixel(&self, x: usize, y: usize, high_map: bool) -> (u8, u8) {
        let map = if high_map { 0x1c00 } else { 0x1800 };
        let index = map + (y / 8) * 32 + x / 8;
        let tile = self.vram[0][index];
        let attr = if self.color { self.vram[1][index] } else { 0 };
        let base = if self.io[0x40] & 0x10 == 0 {
            (0x1000 + i16::from(tile as i8) * 16) as usize
        } else {
            usize::from(tile) * 16
        };
        let mut row = y % 8;
        let mut column = x % 8;
        if attr & 0x40 != 0 {
            row = 7 - row;
        }
        if attr & 0x20 != 0 {
            column = 7 - column;
        }
        (
            self.tile_pixel(usize::from(attr >> 3 & 1), base, row, column),
            attr,
        )
    }

    fn video_bank(&self) -> usize {
        if self.color {
            usize::from(self.io[0x4f] & 1)
        } else {
            0
        }
    }

    fn work_bank(&self, address: u16) -> usize {
        if address & 0x1000 == 0 {
            0
        } else {
            usize::from((self.io[0x70] & 7).max(1))
        }
    }

    fn palette_write(palette: &mut [u8; 64], index: &mut u8, value: u8) {
        let offset = *index & 0x3f;
        palette[usize::from(offset)] = value;
        if *index & 0x80 != 0 {
            *index = 0x80 | (offset.wrapping_add(1) & 0x3f);
        }
    }

    fn joypad(&self) -> u8 {
        let selection = self.io[0] & 0x30;
        let mut active = 0;
        if selection & 0x10 == 0 {
            active |= self.buttons & 15;
        }
        if selection & 0x20 == 0 {
            active |= self.buttons >> 4;
        }
        0xc0 | selection | (15 ^ active)
    }

    fn update_joypad_interrupt(&mut self, before: u8) {
        if before & !self.joypad() & 15 != 0 {
            self.io[0x0f] |= 0x10;
        }
    }

    fn stat(&self) -> u8 {
        let (line, dot) = (self.io[0x44], self.lcd_dot % 456);
        let mode = if self.io[0x40] & 0x80 == 0 {
            0
        } else if line >= 144 {
            1
        } else if dot < 80 {
            2
        } else if dot < 252 {
            3
        } else {
            0
        };
        0x80 | self.io[0x41] | ((u8::from(line == self.io[0x45])) << 2) | mode
    }

    fn update_stat(&mut self) {
        let stat = self.stat();
        let mode = stat & 3;
        let active = self.io[0x40] & 0x80 != 0
            && ((mode < 3 && stat & (8 << mode) != 0) || stat & 0x44 == 0x44);
        if active && !self.stat_line {
            self.io[0x0f] |= 2;
        }
        self.stat_line = active;
    }

    fn timer_signal(&self) -> bool {
        let tac = self.io[7];
        tac & 4 != 0 && self.divider & (1 << [9, 3, 5, 7][usize::from(tac & 3)]) != 0
    }

    fn timer_edge(&mut self, before: bool) {
        if before && !self.timer_signal() {
            let (value, overflow) = self.io[5].overflowing_add(1);
            self.io[5] = value;
            if overflow {
                self.timer_reload = 4;
            }
        }
    }

    fn read_memory(&self, address: u16) -> u8 {
        let offset = usize::from(address);
        match address {
            0x0000..=0x7fff => self.cartridge.read_rom(address),
            0x8000..=0x9fff => self.vram[self.video_bank()][offset - 0x8000],
            0xa000..=0xbfff => self.cartridge.read_ram(address),
            0xc000..=0xfdff => self.wram[self.work_bank(address)][offset & 0xfff],
            0xfe00..=0xfe9f => self.oam[offset - 0xfe00],
            0xff00 => self.joypad(),
            0xff04 => (self.divider >> 8) as u8,
            0xff07 => self.io[7] | 0xf8,
            0xff41 => self.stat(),
            0xff4d if self.color => 0x7e | (u8::from(self.double_speed) << 7) | self.io[0x4d],
            0xff4f if self.color => 0xfe | self.io[0x4f],
            0xff68 | 0xff6a if self.color => self.io[offset - 0xff00] | 0x40,
            0xff69 if self.color => self.bg_palette[usize::from(self.io[0x68] & 0x3f)],
            0xff6b if self.color => self.obj_palette[usize::from(self.io[0x6a] & 0x3f)],
            0xff70 if self.color => self.io[0x70] | 0xf8,
            0xff0f => self.io[0x0f] | 0xe0,
            0xff00..=0xff7f => self.io[offset - 0xff00],
            0xff80..=0xfffe => self.hram[offset - 0xff80],
            0xffff => self.ie,
            _ => 0xff,
        }
    }
}

impl Bus for DmgBus<'_> {
    fn read(&mut self, address: u16) -> u8 {
        self.idle();
        self.read_memory(address)
    }

    fn write(&mut self, address: u16, value: u8) {
        self.idle();
        let offset = usize::from(address);
        match address {
            0..=0x7fff => self.cartridge.control(address, value),
            0x8000..=0x9fff => self.vram[self.video_bank()][offset - 0x8000] = value,
            0xa000..=0xbfff => self.cartridge.write_ram(address, value),
            0xfe00..=0xfe9f => self.oam[offset - 0xfe00] = value,
            0xff00 => {
                let before = self.joypad();
                self.io[0] = value & 0x30;
                self.update_joypad_interrupt(before);
            }
            0xff02 => {
                self.io[2] = value;
                self.serial_ticks = if value & 0x81 == 0x81 { 4096 } else { 0 };
            }
            0xff4d | 0xff4f | 0xff6c if self.color => self.io[offset - 0xff00] = value & 1,
            0xff68 | 0xff6a if self.color => self.io[offset - 0xff00] = value & 0xbf,
            0xff69 if self.color => {
                Self::palette_write(&mut self.bg_palette, &mut self.io[0x68], value)
            }
            0xff6b if self.color => {
                Self::palette_write(&mut self.obj_palette, &mut self.io[0x6a], value)
            }
            0xff70 if self.color => self.io[0x70] = value & 7,
            0xff04 | 0xff07 => {
                let before = self.timer_signal();
                if address == 0xff04 {
                    self.divider = 0;
                } else {
                    self.io[7] = value & 7;
                }
                self.timer_edge(before);
            }
            0xff05 => {
                self.timer_reload = 0;
                self.io[5] = value;
            }
            0xff46 => {
                self.io[0x46] = value;
                for index in 0..160 {
                    self.oam[index] = self.read_memory((u16::from(value) << 8) | index as u16);
                }
            }
            0xc000..=0xfdff => self.wram[self.work_bank(address)][offset & 0xfff] = value,
            0xff44 => {}
            0xff40 => {
                if value & 0x80 == 0 {
                    self.lcd_dot = 0;
                    self.io[0x44] = 0;
                    self.window_latched = false;
                    self.window_line = 0;
                    self.frame.fill(if self.color { 0x7fff } else { 255 });
                }
                self.io[0x40] = value;
                self.update_stat();
            }
            0xff41 => {
                self.io[0x41] = value & 0x78;
                self.update_stat();
            }
            0xff45 => {
                self.io[0x45] = value;
                self.update_stat();
            }
            0xff00..=0xff7f => self.io[offset - 0xff00] = value,
            0xff80..=0xfffe => self.hram[offset - 0xff80] = value,
            0xffff => self.ie = value,
            _ => {}
        }
    }

    fn idle(&mut self) {
        for _ in 0..4 {
            if self.timer_reload != 0 {
                self.timer_reload -= 1;
                if self.timer_reload == 0 {
                    self.io[5] = self.io[6];
                    self.io[0x0f] |= 4;
                }
            }
            let before = self.timer_signal();
            self.divider = self.divider.wrapping_add(1);
            self.timer_edge(before);
        }
        if self.serial_ticks != 0 {
            self.serial_ticks -= 4;
            if self.serial_ticks == 0 {
                self.serial_output = Some(self.io[1]);
                self.io[1] = 0xff;
                self.io[2] &= !0x80;
                self.io[0x0f] |= 8;
            }
        }

        self.elapsed_dots = self
            .elapsed_dots
            .wrapping_add(if self.double_speed { 2 } else { 4 });
        if self.io[0x40] & 0x80 == 0 {
            return;
        }
        self.lcd_dot = (self.lcd_dot + if self.double_speed { 2 } else { 4 }) % (456 * 154);
        self.io[0x44] = (self.lcd_dot / 456) as u8;
        if self.lcd_dot == 0 {
            self.window_latched = false;
            self.window_line = 0;
        }
        let y = usize::from(self.io[0x44]);
        let dot = self.lcd_dot % 456;
        if y < HEIGHT && dot == 4 && y == usize::from(self.io[0x4a]) {
            self.window_latched = true;
        }
        if y < HEIGHT && dot == 252 {
            let mut row = [0; WIDTH];
            if self.render_line(y, self.window_line, self.window_latched, &mut row) {
                self.window_line += 1;
            }
            self.frame[y * WIDTH..(y + 1) * WIDTH].copy_from_slice(&row);
        }
        self.update_stat();
        if self.lcd_dot == 456 * 144 {
            self.io[0x0f] |= 1;
        }
    }

    fn pending_interrupts(&self) -> u8 {
        self.ie & self.io[0x0f]
    }

    fn stop(&mut self) -> bool {
        let before = self.timer_signal();
        self.divider = 0;
        self.timer_edge(before);
        if self.color && self.io[0x4d] != 0 {
            self.double_speed = !self.double_speed;
            self.io[0x4d] = 0;
            false
        } else {
            true
        }
    }

    fn stop_wake_requested(&self) -> bool {
        self.joypad() & 15 != 15
    }

    fn acknowledge_interrupt(&mut self, line: u8) {
        self.io[0x0f] &= !(1 << line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_reproduces_the_same_cpu_memory_and_frame() {
        let mut rom = [0; ROM_SIZE];
        rom[0x100..0x105].copy_from_slice(&[0x3c, 0xe0, 0x43, 0x18, 0xfb]);
        let mut original = Dmg::new(&rom).unwrap();
        for _ in 0..3500 {
            original.step().unwrap();
        }
        let save = original.save_state();
        let mut restored = Dmg::new(&rom).unwrap();
        assert!(restored.restore_state(&save));
        for _ in 0..8000 {
            original.step().unwrap();
            restored.step().unwrap();
        }
        assert_eq!(restored.save_state(), original.save_state());

        let mut damaged = save.clone();
        damaged[80] ^= 1;
        assert!(!restored.restore_state(&damaged));
        assert!(!restored.restore_state(&save[..save.len() - 1]));
        assert_eq!(restored.save_state(), original.save_state());
        rom[0x200] = 1;
        assert!(!Dmg::new(&rom).unwrap().restore_state(&save));
    }
}
