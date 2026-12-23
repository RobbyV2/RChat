#![cfg_attr(target_arch = "wasm32", no_std)]

use core::ptr::null_mut;
use core::sync::atomic::{AtomicUsize, Ordering};

#[cfg(all(target_arch = "wasm32", not(test)))]
#[panic_handler]
fn panic_handler(_info: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// The stable ABI identifier used by RChat plugin packages.
pub const ABI: &[u8] = b"rchat-1";
const HEAP_SIZE: usize = 64 * 1024;
static NEXT: AtomicUsize = AtomicUsize::new(0);
#[unsafe(link_section = ".rchat_plugin_heap")]
static mut HEAP: [u8; HEAP_SIZE] = [0; HEAP_SIZE];

#[repr(C)]
pub struct DispatchResult {
    pub status: u32,
    pub length: u32,
}

#[unsafe(no_mangle)]
pub extern "C" fn rchat_plugin_abi() -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn rchat_alloc(length: usize) -> *mut u8 {
    if length == 0 {
        return null_mut();
    }
    let aligned = match length.checked_add(7).map(|n| n & !7) {
        Some(value) => value,
        None => return null_mut(),
    };
    let start = match NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
        current.checked_add(aligned).filter(|end| *end <= HEAP_SIZE)
    }) {
        Ok(value) => value,
        Err(_) => return null_mut(),
    };
    // The pointer is derived without creating a reference to mutable static storage. The host
    // owns the returned region until rchat_free is called.
    unsafe { (core::ptr::addr_of_mut!(HEAP) as *mut u8).add(start) }
}

#[unsafe(no_mangle)]
pub extern "C" fn rchat_free(_pointer: *mut u8, _length: usize) {}

#[unsafe(no_mangle)]
pub extern "C" fn rchat_activate() -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn rchat_dispatch(_pointer: *const u8, _length: usize) -> DispatchResult {
    DispatchResult {
        status: 0,
        length: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_the_rchat_abi() {
        assert_eq!(rchat_plugin_abi(), 1);
        assert_eq!(ABI, b"rchat-1");
        assert_eq!(rchat_activate(), 0);
        assert_eq!(rchat_dispatch(core::ptr::null(), 0).status, 0);
    }

    #[test]
    fn allocator_returns_aligned_regions_until_the_cap() {
        NEXT.store(0, Ordering::Relaxed);
        let first = rchat_alloc(3);
        let second = rchat_alloc(9);
        assert!(!first.is_null());
        assert!(!second.is_null());
        assert_eq!((second as usize - first as usize) % 8, 0);
        assert!(rchat_alloc(HEAP_SIZE).is_null());
    }
}
