//! Device registers. Every device is mapped at its physical address.

/// A block of 32-bit registers starting at a physical address.
#[derive(Clone, Copy)]
pub struct Regs(pub usize);

impl Regs {
    pub fn read(self, offset: usize) -> u32 {
        unsafe { ((self.0 + offset) as *const u32).read_volatile() }
    }
    pub fn write(self, offset: usize, value: u32) {
        unsafe { ((self.0 + offset) as *mut u32).write_volatile(value) }
    }
    pub fn set(self, offset: usize, bits: u32) {
        self.write(offset, self.read(offset) | bits)
    }
    pub fn clear(self, offset: usize, bits: u32) {
        self.write(offset, self.read(offset) & !bits)
    }
}
