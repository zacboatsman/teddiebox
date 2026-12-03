//! MMA8451Q registers.
//!
//! Addresses and fields from the NXP datasheet (MMA8451Q Rev. 10.3). The
//! values are stock firmware's.

/// The part's address on this board: SA0 tied high.
pub const ADDRESS: u8 = 0x1D;

/// Identity register. Reads [`DEVICE_ID`] on an MMA8451Q.
pub const WHO_AM_I: u8 = 0x0D;
pub const DEVICE_ID: u8 = 0x1A;

/// FIFO status: overflow (D7) and the number of samples waiting (D5:D0).
pub const F_STATUS: u8 = 0x00;
pub const F_STATUS_OVF: u8 = 0x80;
pub const F_STATUS_CNT: u8 = 0x3F;

/// The FIFO's data. With `F_READ` set, a sample is three bytes: the top
/// eight bits of X, Y and Z.
pub const F_DATA: u8 = 0x01;

/// FIFO mode and watermark.
pub const F_SETUP: u8 = 0x09;
/// `F_SETUP`: trigger mode (`F_MODE = 11`), keeping 16 samples from before
/// the trigger.
pub const F_SETUP_TRIGGER_16: u8 = 0xD0;

/// Which events trigger the FIFO.
pub const TRIG_CFG: u8 = 0x0A;
/// `TRIG_CFG`: a pulse.
pub const TRIG_CFG_PULSE: u8 = 0x08;

/// Interrupt source. Read to clear what is latched.
pub const INT_SOURCE: u8 = 0x0C;
/// Freefall and motion source. Read to clear what is latched.
pub const FF_MT_SRC: u8 = 0x16;

/// Full-scale range.
pub const XYZ_DATA_CFG: u8 = 0x0E;
/// `XYZ_DATA_CFG`: +/-8 g.
pub const XYZ_DATA_CFG_8G: u8 = 0x02;

/// High-pass cutoff, and the pulse detector's filters.
pub const HP_FILTER_CUTOFF: u8 = 0x0F;
/// `HP_FILTER_CUTOFF`: the pulse detector's low-pass filter on.
pub const HP_FILTER_CUTOFF_PULSE_LPF: u8 = 0x10;

/// Pulse detection: which axes, and latching.
pub const PULSE_CFG: u8 = 0x21;
/// `PULSE_CFG`: latched (`ELE`), single pulses on Z and Y.
pub const PULSE_CFG_LATCH_ZY: u8 = 0x54;
/// Pulse source: event active (D7), Z (D6), Y (D5). Read to clear it.
pub const PULSE_SRC: u8 = 0x22;
pub const PULSE_SRC_EA: u8 = 0x80;
pub const PULSE_SRC_AXZ: u8 = 0x40;
pub const PULSE_SRC_AXY: u8 = 0x20;

/// Pulse thresholds per axis, in steps of 0.063 g.
pub const PULSE_THSX: u8 = 0x23;
pub const PULSE_THSY: u8 = 0x24;
pub const PULSE_THSZ: u8 = 0x25;
/// The pulse time limit and the latency after a pulse.
pub const PULSE_TMLT: u8 = 0x26;
pub const PULSE_LTCY: u8 = 0x27;

/// Data rate, fast read and active mode.
pub const CTRL_REG1: u8 = 0x2A;
/// `CTRL_REG1`: 800 Hz and 8-bit fast read (`F_READ`), in standby.
pub const CTRL_REG1_F_READ: u8 = 0x02;
/// `CTRL_REG1`: the same, active.
pub const CTRL_REG1_F_READ_ACTIVE: u8 = 0x03;
/// Oversampling modes.
pub const CTRL_REG2: u8 = 0x2B;
/// `CTRL_REG2`: normal mode.
pub const CTRL_REG2_NORMAL: u8 = 0x00;
/// Wake sources and interrupt polarity.
pub const CTRL_REG3: u8 = 0x2C;
/// `CTRL_REG3`: a pulse wakes the part, interrupts active high.
pub const CTRL_REG3_WAKE_PULSE_HIGH: u8 = 0x12;
/// Interrupt enables.
pub const CTRL_REG4: u8 = 0x2D;
/// `CTRL_REG4`: the FIFO interrupt.
pub const CTRL_REG4_INT_EN_FIFO: u8 = 0x40;
/// Interrupt routing.
pub const CTRL_REG5: u8 = 0x2E;
/// `CTRL_REG5`: the FIFO interrupt on INT1.
pub const CTRL_REG5_FIFO_INT1: u8 = 0x40;
