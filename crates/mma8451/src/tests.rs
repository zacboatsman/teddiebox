extern crate std;
use std::vec;
use std::vec::Vec;

use super::*;
use embedded_hal_mock::eh1::i2c::{Mock as I2cMock, Transaction};

const ADDR: u8 = 0x1D;

/// Every byte is written by hand rather than taken from `regs`, so the tests
/// can disagree with the code.
#[test]
fn the_identity_register_is_read_from_0x0d() {
    // Given
    let expected = [Transaction::write_read(ADDR, vec![0x0D], vec![0x1A])];
    let mut dev = Mma8451::new(I2cMock::new(&expected));

    // When
    let present = dev.is_present();

    // Then
    assert_eq!(present, Ok(true));
    dev.release().done();
}

#[test]
fn a_foreign_device_id_is_not_an_mma8451() {
    // Given
    let expected = [Transaction::write_read(ADDR, vec![0x0D], vec![0x33])];
    let mut dev = Mma8451::new(I2cMock::new(&expected));

    // When
    let present = dev.is_present();

    // Then
    assert_eq!(present, Ok(false));
    dev.release().done();
}

/// Stock firmware's set-up, in its order: the latched sources read,
/// standby with fast read, +/-8 g, normal mode, the FIFO in trigger mode on
/// a pulse, single pulses on Y and Z at 63 steps, the pulse filter, the
/// FIFO interrupt on INT1, active, and the sources read again.
#[test]
fn initialisation_configures_the_part_as_stock_does() {
    // Given
    let expected = [
        Transaction::write_read(ADDR, vec![0x0C], vec![0x00]),
        Transaction::write_read(ADDR, vec![0x16], vec![0x00]),
        Transaction::write(ADDR, vec![0x2A, 0x02]),
        Transaction::write(ADDR, vec![0x0E, 0x02]),
        Transaction::write(ADDR, vec![0x2B, 0x00]),
        Transaction::write(ADDR, vec![0x09, 0xD0]),
        Transaction::write(ADDR, vec![0x0A, 0x08]),
        Transaction::write(ADDR, vec![0x21, 0x54]),
        Transaction::write(ADDR, vec![0x23, 0x1B]),
        Transaction::write(ADDR, vec![0x24, 0x3F]),
        Transaction::write(ADDR, vec![0x25, 0x3F]),
        Transaction::write(ADDR, vec![0x26, 0x28]),
        Transaction::write(ADDR, vec![0x27, 0x7F]),
        Transaction::write(ADDR, vec![0x0F, 0x10]),
        Transaction::write(ADDR, vec![0x2C, 0x12]),
        Transaction::write(ADDR, vec![0x2D, 0x40]),
        Transaction::write(ADDR, vec![0x2E, 0x40]),
        Transaction::write(ADDR, vec![0x2A, 0x03]),
        Transaction::write_read(ADDR, vec![0x0C], vec![0x00]),
        Transaction::write_read(ADDR, vec![0x16], vec![0x00]),
    ];
    let mut dev = Mma8451::new(I2cMock::new(&expected));

    // When
    let initialised = dev.init();

    // Then
    assert_eq!(initialised, Ok(()));
    dev.release().done();
}

/// With fast read, a sample is one signed byte per axis. Stock firmware
/// scales it by 64 to milligees.
#[test]
fn fifo_samples_are_read_as_milligees() {
    // Given: two samples waiting
    let expected = [
        Transaction::write_read(ADDR, vec![0x00], vec![0x02]),
        Transaction::write_read(ADDR, vec![0x01], vec![0xF0, 0x01, 0x00, 0x7F, 0x80, 0xFF]),
    ];
    let mut dev = Mma8451::new(I2cMock::new(&expected));
    let mut samples = [[0i16; 3]; FIFO_DEPTH];

    // When
    let fifo = dev.fifo_mg(&mut samples);

    // Then
    assert_eq!(
        fifo,
        Ok(Fifo {
            samples: 2,
            full: false
        })
    );
    assert_eq!(samples[..2], [[-1024, 64, 0], [8128, -8192, -64]]);
    dev.release().done();
}

/// The FIFO overflows once a trigger has filled it: the samples around a
/// pulse are all there.
#[test]
fn a_full_fifo_is_reported_full() {
    // Given
    let data: Vec<u8> = (0..FIFO_DEPTH * 3).map(|_| 0).collect();
    let expected = [
        Transaction::write_read(ADDR, vec![0x00], vec![0xA0]),
        Transaction::write_read(ADDR, vec![0x01], data),
    ];
    let mut dev = Mma8451::new(I2cMock::new(&expected));
    let mut samples = [[0i16; 3]; FIFO_DEPTH];

    // When
    let fifo = dev.fifo_mg(&mut samples);

    // Then
    assert_eq!(
        fifo,
        Ok(Fifo {
            samples: 32,
            full: true
        })
    );
    dev.release().done();
}

#[test]
fn an_empty_fifo_reads_no_data() {
    // Given
    let expected = [Transaction::write_read(ADDR, vec![0x00], vec![0x00])];
    let mut dev = Mma8451::new(I2cMock::new(&expected));
    let mut samples = [[0i16; 3]; FIFO_DEPTH];

    // When
    let fifo = dev.fifo_mg(&mut samples);

    // Then
    assert_eq!(
        fifo,
        Ok(Fifo {
            samples: 0,
            full: false
        })
    );
    dev.release().done();
}

/// The count has six bits; anything over 32 is not a count the part gives.
#[test]
fn a_count_over_the_fifo_depth_reads_no_more_than_it_holds() {
    // Given
    let data: Vec<u8> = (0..FIFO_DEPTH * 3).map(|_| 0).collect();
    let expected = [
        Transaction::write_read(ADDR, vec![0x00], vec![0x3F]),
        Transaction::write_read(ADDR, vec![0x01], data),
    ];
    let mut dev = Mma8451::new(I2cMock::new(&expected));
    let mut samples = [[0i16; 3]; FIFO_DEPTH];

    // When
    let fifo = dev.fifo_mg(&mut samples);

    // Then
    assert_eq!(fifo.map(|f| f.samples), Ok(32));
    dev.release().done();
}

/// As stock reads a click: an active event, or a pulse
/// on Y or Z.
#[test]
fn a_latched_pulse_is_taken_from_pulse_src() {
    // Given
    let sources = [0x80, 0x40, 0x20, 0x10, 0x00];
    let expected: Vec<Transaction> = sources
        .iter()
        .map(|&src| Transaction::write_read(ADDR, vec![0x22], vec![src]))
        .collect();
    let mut dev = Mma8451::new(I2cMock::new(&expected));

    // When
    let pulses = sources.map(|_| dev.take_pulse());

    // Then
    assert_eq!(pulses, [Ok(true), Ok(true), Ok(true), Ok(false), Ok(false)]);
    dev.release().done();
}
