#![no_std]

//! Driver for the NXP MMA8451Q accelerometer, which some boxes carry instead
//! of the LIS3DH.
//!
//! Set up as stock firmware sets it up: the part detects a pulse itself,
//! keeps the samples around it in its FIFO and raises INT1 once the FIFO is
//! full. Which side of the box a pulse came from is decided in
//! `teddiebox_board`; this crate only moves bytes.

pub mod regs;

use embedded_hal::i2c::I2c;

/// Samples the FIFO holds when full.
pub const FIFO_DEPTH: usize = 32;

/// Milligees per count of a fast-read sample: stock firmware's
/// 64, for the 62.5 of +/-8 g in eight bits.
const MG_PER_COUNT_SHIFT: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error<E> {
    Bus(E),
}

/// What a FIFO read found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fifo {
    /// How many samples were read, oldest first.
    pub samples: usize,
    /// The FIFO had overflowed: a trigger filled it.
    pub full: bool,
}

pub struct Mma8451<I2C> {
    i2c: I2C,
}

impl<I2C, E> Mma8451<I2C>
where
    I2C: I2c<Error = E>,
{
    /// The part at [`regs::ADDRESS`], the only address it has on this board.
    pub const fn new(i2c: I2C) -> Self {
        Self { i2c }
    }

    pub fn release(self) -> I2C {
        self.i2c
    }

    /// True when the identity register reads what an MMA8451Q reads.
    pub fn is_present(&mut self) -> Result<bool, Error<E>> {
        Ok(self.read(regs::WHO_AM_I)? == regs::DEVICE_ID)
    }

    /// Starts the part as stock firmware does.
    ///
    /// +/-8 g, read in eight bits at 800 Hz. A single pulse on Y or Z over
    /// 63 steps, about 4 g, is detected and latched, and triggers the FIFO,
    /// which keeps 16 samples from before it. INT1 rises, active high, once
    /// the FIFO is full. The latched sources are read before and after, so
    /// nothing from before the start is left raised.
    pub fn init(&mut self) -> Result<(), Error<E>> {
        self.clear_sources()?;
        for write in [
            [regs::CTRL_REG1, regs::CTRL_REG1_F_READ],
            [regs::XYZ_DATA_CFG, regs::XYZ_DATA_CFG_8G],
            [regs::CTRL_REG2, regs::CTRL_REG2_NORMAL],
            [regs::F_SETUP, regs::F_SETUP_TRIGGER_16],
            [regs::TRIG_CFG, regs::TRIG_CFG_PULSE],
            [regs::PULSE_CFG, regs::PULSE_CFG_LATCH_ZY],
            [regs::PULSE_THSX, 0x1B],
            [regs::PULSE_THSY, 0x3F],
            [regs::PULSE_THSZ, 0x3F],
            [regs::PULSE_TMLT, 0x28],
            [regs::PULSE_LTCY, 0x7F],
            [regs::HP_FILTER_CUTOFF, regs::HP_FILTER_CUTOFF_PULSE_LPF],
            [regs::CTRL_REG3, regs::CTRL_REG3_WAKE_PULSE_HIGH],
            [regs::CTRL_REG4, regs::CTRL_REG4_INT_EN_FIFO],
            [regs::CTRL_REG5, regs::CTRL_REG5_FIFO_INT1],
            // Active last, once everything it runs with is set.
            [regs::CTRL_REG1, regs::CTRL_REG1_F_READ_ACTIVE],
        ] {
            self.i2c.write(regs::ADDRESS, &write).map_err(Error::Bus)?;
        }
        self.clear_sources()
    }

    /// Reads the samples waiting in the FIFO into `out`, oldest first, in
    /// milligees, as stock firmware reads them.
    pub fn fifo_mg(&mut self, out: &mut [[i16; 3]; FIFO_DEPTH]) -> Result<Fifo, Error<E>> {
        let status = self.read(regs::F_STATUS)?;
        let samples = usize::from(status & regs::F_STATUS_CNT).min(FIFO_DEPTH);
        let full = status & regs::F_STATUS_OVF != 0;
        if samples > 0 {
            let mut raw = [0u8; FIFO_DEPTH * 3];
            let raw = &mut raw[..samples * 3];
            self.i2c
                .write_read(regs::ADDRESS, &[regs::F_DATA], raw)
                .map_err(Error::Bus)?;
            for (sample, bytes) in out.iter_mut().zip(raw.chunks_exact(3)) {
                *sample =
                    core::array::from_fn(|axis| i16::from(bytes[axis] as i8) << MG_PER_COUNT_SHIFT);
            }
        }
        Ok(Fifo { samples, full })
    }

    /// Takes the latched pulse: true for an active event or a pulse on Y or
    /// Z, as stock firmware reads it.
    ///
    /// Reading `PULSE_SRC` clears the latch, so each pulse is taken once.
    pub fn take_pulse(&mut self) -> Result<bool, Error<E>> {
        let src = self.read(regs::PULSE_SRC)?;
        Ok(src & (regs::PULSE_SRC_EA | regs::PULSE_SRC_AXZ | regs::PULSE_SRC_AXY) != 0)
    }

    fn clear_sources(&mut self) -> Result<(), Error<E>> {
        self.read(regs::INT_SOURCE)?;
        self.read(regs::FF_MT_SRC)?;
        Ok(())
    }

    fn read(&mut self, register: u8) -> Result<u8, Error<E>> {
        let mut buf = [0u8; 1];
        self.i2c
            .write_read(regs::ADDRESS, &[register], &mut buf)
            .map_err(Error::Bus)?;
        Ok(buf[0])
    }
}

#[cfg(test)]
mod tests;
