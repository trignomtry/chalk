//! Minimal runtime support for the generated component bindings.
//!
//! This is the small part of the upstream `wit-bindgen` runtime that Chalk's bindings need,
//! kept in-tree so the SDK has no external dependencies and no procedural macros.

/// Passes the import block straight through. The generated code wraps each host import in this
/// macro so that a native build could substitute resolvers; Chalk apps are Wasm only.
#[macro_export]
#[doc(hidden)]
macro_rules! __chalk_extern_wasm {
    ($($t:tt)*) => { $($t)* };
}

#[doc(hidden)]
pub use crate::__chalk_extern_wasm as extern_wasm;

/// Generated exports call this first. A plain `wasm32-unknown-unknown` module has no static
/// constructors to run, so there is nothing to do.
#[doc(hidden)]
pub fn run_ctors_once() {}

/// Keeps `cabi_realloc` linked into the final module even though nothing calls it from Rust.
#[doc(hidden)]
pub fn maybe_link_cabi_realloc() {
    #[used]
    static KEEP: unsafe extern "C" fn(*mut u8, usize, usize, usize) -> *mut u8 = cabi_realloc;
}

/// The canonical ABI's allocator hook. The host calls this to place strings it returns.
///
/// # Safety
/// Called only by the Component Model runtime, following the canonical ABI's contract.
#[doc(hidden)]
#[unsafe(export_name = "cabi_realloc")]
pub unsafe extern "C" fn cabi_realloc(
    old_ptr: *mut u8,
    old_len: usize,
    align: usize,
    new_len: usize,
) -> *mut u8 {
    use std::alloc::{self, Layout};
    let layout;
    let ptr = if old_len == 0 {
        if new_len == 0 {
            return align as *mut u8;
        }
        layout = unsafe { Layout::from_size_align_unchecked(new_len, align) };
        unsafe { alloc::alloc(layout) }
    } else {
        layout = unsafe { Layout::from_size_align_unchecked(old_len, align) };
        unsafe { alloc::realloc(old_ptr, layout, new_len) }
    };
    if ptr.is_null() {
        // Out of memory: trap. The host reports it as a resource-limit failure.
        std::process::abort();
    }
    ptr
}
