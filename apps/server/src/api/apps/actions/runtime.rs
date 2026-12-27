//! An import-free Wasm32 module exports memory and run(ptr,len) -> i64.
//! The input is UTF-8 JSON at offset zero. The output packs its pointer in
//! the high 32 bits and its byte length in the low 32 bits. Each run owns
//! its entire store, including initialization and any memory growth.

use super::{ApiError, Output, invalid};
use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use tokio::{
    sync::Semaphore,
    time::{Duration, timeout},
};
use wasmi::{
    CompilationMode, Config, EnforcedLimits, Engine, ExternType, Linker, Module, Store,
    StoreLimitsBuilder, TrapCode, ValType,
};

pub(super) const FUEL: u64 = 1_000_000;
pub(super) const MESSAGE: usize = 32 * 1024;
const CODE: usize = 64 * 1024;
const PAGES: usize = 16;
const DEADLINE: Duration = Duration::from_millis(750);
static WORKERS: Semaphore = Semaphore::const_new(8);

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Code {
    lang: String,
    src: String,
    export: Option<String>,
}

impl Code {
    fn entry(&self) -> &str {
        self.export.as_deref().unwrap_or("run")
    }

    pub(super) fn bytes(&self) -> Result<Vec<u8>, ApiError> {
        let entry = self.entry();
        if self.lang != "wasm"
            || self.src.len() > (CODE * 4).div_ceil(3)
            || !(1..=64).contains(&entry.len())
            || !entry
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(invalid());
        }
        let bytes = URL_SAFE_NO_PAD.decode(&self.src).map_err(|_| invalid())?;
        if bytes.len() > CODE || !bytes.starts_with(b"\0asm\x01\0\0\0") {
            return Err(invalid());
        }
        Ok(bytes)
    }

    // Installation validates the binary and ABI without instantiating it.
    // The same checks run again on the worker before a guest is started.
    pub(super) fn module(&self, bytes: &[u8]) -> Result<Module, ApiError> {
        let mut config = Config::default();
        config
            .consume_fuel(true)
            .enforced_limits(EnforcedLimits::strict())
            .compilation_mode(CompilationMode::Eager)
            .set_max_recursion_depth(64)
            .set_max_stack_height(128 * 1024)
            .ignore_custom_sections(true)
            .wasm_memory64(false)
            .wasm_multi_memory(false)
            .wasm_custom_page_sizes(false)
            .wasm_reference_types(false)
            .wasm_tail_call(false)
            .wasm_extended_const(false);
        let module = Module::new(&Engine::new(&config), bytes).map_err(|_| invalid())?;
        let Some(ExternType::Memory(memory)) = module.get_export("memory") else {
            return Err(invalid());
        };
        let Some(ExternType::Func(entry)) = module.get_export(self.entry()) else {
            return Err(invalid());
        };
        if module.imports().next().is_some()
            || !(1..=PAGES as u64).contains(&memory.minimum())
            || memory.maximum().is_some_and(|n| n > PAGES as u64)
            || entry.params() != [ValType::I32, ValType::I32]
            || entry.results() != [ValType::I64]
        {
            return Err(invalid());
        }
        Ok(module)
    }

    fn execute(self, input: &[u8], fuel: u64) -> Result<Output, ApiError> {
        if input.len() > MESSAGE || !(1..=FUEL).contains(&fuel) {
            return Err(invalid());
        }
        let module = self.module(&self.bytes()?)?;
        let engine = module.engine();
        let limits = StoreLimitsBuilder::new()
            .instances(1)
            .memories(1)
            .memory_size(PAGES * 65_536)
            .tables(1)
            .table_elements(256)
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(engine, limits);
        store.limiter(|limits| limits);
        store.set_fuel(fuel).map_err(|_| failed())?;
        // The empty linker gives the module no WASI, imports or host state.
        let instance = Linker::new(engine)
            .instantiate_and_start(&mut store, &module)
            .map_err(|error| trap(error, fuel))?;
        let memory = instance.get_memory(&store, "memory").ok_or_else(failed)?;
        let run = instance
            .get_typed_func::<(u32, u32), u64>(&store, self.entry())
            .map_err(|_| failed())?;
        memory.write(&mut store, 0, input).map_err(|_| failed())?;
        let packed = run
            .call(&mut store, (0, input.len() as u32))
            .map_err(|error| trap(error, fuel))?;
        let ptr = (packed >> 32) as usize;
        let length = packed as u32 as usize;
        if length > MESSAGE {
            return Err(ApiError::account_limit(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Action output is too large.",
                "app_action_output_bytes",
                MESSAGE as u32,
            ));
        }
        let bytes = memory
            .data(&store)
            .get(ptr..)
            .and_then(|rest| rest.get(..length))
            .ok_or_else(failed)?;
        serde_json::from_slice(bytes).map_err(|_| failed())
    }

    pub(super) async fn run(self, input: Vec<u8>, fuel: u64) -> Result<Output, ApiError> {
        let permit = WORKERS
            .try_acquire()
            .map_err(|_| ApiError::unavailable("App actions are busy.", Some(1)))?;
        // A timed-out or disconnected caller must not free a slot while the
        // fuel-limited worker is still finishing. Workers never hold the DB.
        let mut worker = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            self.execute(&input, fuel)
        });
        match timeout(DEADLINE, &mut worker).await {
            Ok(result) => result.map_err(|_| failed())?,
            Err(_) => {
                worker.abort();
                Err(super::timed_out())
            }
        }
    }
}

fn failed() -> ApiError {
    ApiError::app(StatusCode::BAD_REQUEST, "The app action failed.")
}

fn trap(error: wasmi::Error, fuel: u64) -> ApiError {
    match error.as_trap_code() {
        Some(TrapCode::OutOfFuel) => ApiError::account_limit(
            StatusCode::BAD_REQUEST,
            "Action ran out of fuel.",
            "app_action_fuel",
            fuel as u32,
        ),
        Some(TrapCode::GrowthOperationLimited | TrapCode::StackOverflow) => ApiError::app(
            StatusCode::BAD_REQUEST,
            "Action exceeded its memory or stack limit.",
        ),
        _ => failed(),
    }
}
