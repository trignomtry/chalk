//! The one Wasmtime configuration used everywhere (validation and execution), so that an
//! artifact accepted at build time is judged by exactly the rules it will run under.

use wasmtime::{Config, Engine, OptLevel, Strategy};

/// Builds the engine. Only the WebAssembly features a Rust `wasm32-unknown-unknown` build
/// legitimately needs are on. Threads, SIMD, memory64, exceptions, GC, tail calls and multiple
/// memories are off, so a module that uses them fails validation.
pub fn engine() -> Result<Engine, String> {
    let mut c = Config::new();
    c.strategy(Strategy::Cranelift);
    c.cranelift_opt_level(OptLevel::Speed);
    c.wasm_component_model(true);
    // Deterministic CPU budget plus a wall-clock backstop.
    c.consume_fuel(true);
    c.epoch_interruption(true);
    c.max_wasm_stack(1024 * 1024);
    c.wasm_simd(false);
    c.wasm_relaxed_simd(false);
    c.wasm_memory64(false);
    c.wasm_multi_memory(false);
    c.wasm_tail_call(false);
    c.wasm_custom_page_sizes(false);
    c.wasm_wide_arithmetic(false);
    // What Rust emits by default.
    c.wasm_bulk_memory(true);
    c.wasm_multi_value(true);
    c.debug_info(false);
    Engine::new(&c).map_err(|e| format!("could not create the Wasm engine: {e}"))
}
