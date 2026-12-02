//! The box's modular exponentiation, as the heap sees it.
//!
//! On the box, mbedtls's RSA operations go to the RSA peripheral through
//! `EspExpMod` (`mbedtls-rs-sys`, `src/hook/backend/esp/exp_mod.rs`), which
//! allocates differently from mbedtls's software path. This hook makes the
//! same allocations in the same order; only the peripheral's arithmetic,
//! which needs no heap, is done here in software and left out of the trace.

use mbedtls_rs::sys::hook::exp_mod::{hook_exp_mod, MbedtlsMpiExpMod};
use mbedtls_rs::sys::{
    mbedtls_mpi, mbedtls_mpi_cmp_int, mbedtls_mpi_exp_mod_soft, mbedtls_mpi_free, mbedtls_mpi_grow,
    mbedtls_mpi_init, mbedtls_mpi_lset, mbedtls_mpi_mod_mpi, mbedtls_mpi_set_bit, MbedtlsError,
    MBEDTLS_ERR_MPI_BAD_INPUT_DATA,
};

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::trace;

static OPERATIONS: AtomicUsize = AtomicUsize::new(0);

/// How many exponentiations ran since the last call. A resumed handshake
/// runs none: no certificate to verify, no key to sign with.
pub fn take_operations() -> usize {
    OPERATIONS.swap(0, Ordering::Relaxed)
}

/// Routes mbedtls's modular exponentiation through [`BoxExpMod`].
pub fn install() {
    static HOOK: BoxExpMod = BoxExpMod;
    // SAFETY: registered before any mbedtls state exists.
    unsafe { hook_exp_mod(Some(&HOOK)) };
}

struct BoxExpMod;

/// The operand sizes the ESP32-S3's peripheral takes, in 32-bit words
/// (`Route::route_for` in `exp_mod_route.rs`); any other goes to software on
/// the box too.
const HARDWARE_WORDS: [usize; 6] = [8, 12, 16, 32, 64, 128];

impl MbedtlsMpiExpMod for BoxExpMod {
    fn exp_mod(
        &self,
        z: &mut mbedtls_mpi,
        x: &mbedtls_mpi,
        y: &mbedtls_mpi,
        m: &mbedtls_mpi,
        mut prec_rr: Option<&mut mbedtls_mpi>,
    ) -> Result<(), MbedtlsError> {
        OPERATIONS.fetch_add(1, Ordering::Relaxed);
        // The same checks, in the same order, as `EspExpMod::exp_mod`.
        if m.private_p.is_null() || m.private_n == 0 {
            return Err(MbedtlsError::new(MBEDTLS_ERR_MPI_BAD_INPUT_DATA));
        }
        if (x.private_n > 0 && x.private_p.is_null()) || (y.private_n > 0 && y.private_p.is_null())
        {
            return Err(MbedtlsError::new(MBEDTLS_ERR_MPI_BAD_INPUT_DATA));
        }
        // SAFETY: `m` and `y` are valid big integers, checked above.
        unsafe {
            if mbedtls_mpi_cmp_int(m, 0) <= 0 || m.private_p.read() & 1 == 0 {
                return Err(MbedtlsError::new(MBEDTLS_ERR_MPI_BAD_INPUT_DATA));
            }
            if mbedtls_mpi_cmp_int(y, 0) < 0 {
                return Err(MbedtlsError::new(MBEDTLS_ERR_MPI_BAD_INPUT_DATA));
            }
            if mbedtls_mpi_cmp_int(y, 0) == 0 {
                return check(mbedtls_mpi_lset(z, 1));
            }
        }
        if x.private_s == -1 {
            return soft(z, x, y, m, prec_rr);
        }

        let m_words = words(m);
        let num_words = m_words.max(words(x)).max(words(y));
        if !HARDWARE_WORDS.contains(&num_words) {
            return soft(z, x, y, m, prec_rr);
        }

        let mut rinv_new = Mpi::new();
        let rinv: &mut mbedtls_mpi = match prec_rr.as_mut() {
            Some(rr) => rr,
            None => &mut rinv_new.0,
        };
        if rinv.private_p.is_null() {
            let mut rr = Mpi::new();
            // SAFETY: `rr`, `rinv` and `m` are valid big integers.
            unsafe {
                check(mbedtls_mpi_set_bit(&mut rr.0, num_words * 32 * 2, 1))?;
                check(mbedtls_mpi_mod_mpi(rinv, &rr.0, m))?;
            }
        }
        // SAFETY: `z` is a valid big integer.
        check(unsafe { mbedtls_mpi_grow(z, m_words) })?;

        // The peripheral writes `m_words` words of the result into `z`.
        trace::unrecorded(|| {
            let mut result = Mpi::new();
            // SAFETY: valid big integers; no precomputed value is passed, so
            // the caller's is left as the box leaves it.
            check(unsafe {
                mbedtls_mpi_exp_mod_soft(&mut result.0, x, y, m, core::ptr::null_mut())
            })?;
            let n = words(&result.0);
            // SAFETY: `z` holds at least `m_words` words, and the result,
            // reduced mod `m`, at most that many.
            unsafe {
                core::ptr::write_bytes(z.private_p, 0, m_words);
                core::ptr::copy_nonoverlapping(result.0.private_p, z.private_p, n);
            }
            Ok(())
        })?;
        z.private_s = 1;
        Ok(())
    }
}

/// `EspExpMod::soft`: mbedtls's own path, which the box takes too.
fn soft(
    z: &mut mbedtls_mpi,
    x: &mbedtls_mpi,
    y: &mbedtls_mpi,
    m: &mbedtls_mpi,
    prec_rr: Option<&mut mbedtls_mpi>,
) -> Result<(), MbedtlsError> {
    let rr = prec_rr.map_or(core::ptr::null_mut(), |rr| rr as *mut _);
    // SAFETY: valid big integers, and `rr` null or valid.
    check(unsafe { mbedtls_mpi_exp_mod_soft(z, x, y, m, rr) })
}

/// Words in use, as `mpi_words` in `exp_mod.rs` counts them.
fn words(x: &mbedtls_mpi) -> usize {
    let mut n = usize::from(x.private_n);
    // SAFETY: `private_p` holds `private_n` words.
    while n > 0 && unsafe { x.private_p.add(n - 1).read() } == 0 {
        n -= 1;
    }
    n
}

fn check(ret: i32) -> Result<(), MbedtlsError> {
    if ret == 0 {
        Ok(())
    } else {
        Err(MbedtlsError::new(ret))
    }
}

/// A local big integer, freed when it goes out of scope (`MpiGuard`).
struct Mpi(mbedtls_mpi);

impl Mpi {
    fn new() -> Self {
        let mut mpi = mbedtls_mpi {
            private_s: 0,
            private_n: 0,
            private_p: core::ptr::null_mut(),
        };
        // SAFETY: initialises a big integer that owns nothing yet.
        unsafe { mbedtls_mpi_init(&mut mpi) };
        Self(mpi)
    }
}

impl Drop for Mpi {
    fn drop(&mut self) {
        // SAFETY: a big integer this guard initialised.
        unsafe { mbedtls_mpi_free(&mut self.0) };
    }
}
