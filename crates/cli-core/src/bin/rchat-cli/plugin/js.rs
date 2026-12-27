//! One QuickJS instance per approved JS-only worker. The C interpreter,
//! parser, promise queue and all plugin code run *inside* metered Wasm.
//! The only shared object is the compiled, pinned interpreter module.
use super::{
    Exit, Package, Result,
    package::digest,
    problem,
    runtime::MESSAGE,
    wasm::{PAGES, TABLE},
};
use flate2::read::GzDecoder;
use serde_json::json;
use std::{io::Read, sync::OnceLock, thread};
use tessera_quickjs_wasm::{ABI_VERSION, WASM_GZ, WASM_LEN, WASM_SHA256};
use wasmi::{
    Caller, CompilationMode, Config, EnforcedLimits, Engine, Error, Linker, Memory, Module, Store,
    StoreLimits, StoreLimitsBuilder, TrapCode,
};
use zeroize::Zeroizing;

type Guest<T> = std::result::Result<T, Error>;
type Bytes = Zeroizing<Vec<u8>>;

const HEAP: u32 = 16 * 1024 * 1024;
// A JS step includes the QuickJS interpreter and its parser. Charge those
// instructions against the same command budget, including dependency startup.
const INTERPRETER_FUEL_PER_UNIT: u64 = 8;
const SHIM: &str = include_str!("js/worker.js");
const SLOT: &str = "// RCHAT_WORKER_SOURCE";

fn interpreter() -> Option<&'static Module> {
    static MODULE: OnceLock<Option<Module>> = OnceLock::new();
    MODULE
        .get_or_init(|| {
            let mut bytes = Vec::with_capacity(WASM_LEN);
            GzDecoder::new(WASM_GZ)
                .take(WASM_LEN as u64 + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if ABI_VERSION != 1 || bytes.len() != WASM_LEN || digest(&bytes) != WASM_SHA256 {
                return None;
            }
            // Only this fixed interpreter is compiled ahead of time. A warm cache
            // must not change the fuel available to an untrusted worker.
            let mut config = Config::default();
            config
                .compilation_mode(CompilationMode::Eager)
                .consume_fuel(true)
                .enforced_limits(EnforcedLimits::strict())
                .set_max_recursion_depth(128)
                .set_max_stack_height(512 * 1024)
                .set_max_cached_stacks(0)
                .ignore_custom_sections(true);
            Module::new(&Engine::new(&config), bytes).ok()
        })
        .as_ref()
}

// The guest shim's host(name, args) ABI first asks for a reply length,
// then provides a destination. Enforce the entire exchange in Rust even
// if the worker tampers with its JS globals or the guest interpreter.
enum Port {
    Start(Bytes),
    Deliver(Bytes),
    Running,
    Acknowledge(Option<String>),
    Done(Option<String>),
}

struct State {
    limits: StoreLimits,
    port: Port,
}

fn denied() -> Error {
    Error::new("denied")
}

fn memory(caller: &Caller<'_, State>) -> Guest<Memory> {
    caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .ok_or_else(denied)
}

const ACK: &[u8] = br#"{"ok":null}"#;

fn request(
    mut caller: Caller<'_, State>,
    name: u32,
    name_len: u32,
    args: u32,
    len: u32,
) -> Guest<u32> {
    let memory = memory(&caller)?;
    let mut op = [0; 5];
    if name_len != op.len() as u32 {
        return Err(denied());
    }
    memory.read(&caller, name as usize, &mut op)?;
    let port = std::mem::replace(&mut caller.data_mut().port, Port::Running);
    match (&op, port) {
        (b"start", Port::Start(data)) => {
            let size = data.len() as u32;
            caller.data_mut().port = Port::Deliver(data);
            Ok(size)
        }
        (b"reply", Port::Running) => {
            // JSON can encode a single control byte as six ASCII bytes.
            if len as usize > 6 * MESSAGE + 2 {
                return Err(TrapCode::GrowthOperationLimited.into());
            }
            let bytes = memory
                .data(&caller)
                .get(args as usize..)
                .and_then(|s| s.get(..len as usize))
                .ok_or_else(denied)?;
            let text: Option<String> = serde_json::from_slice(bytes).map_err(|_| denied())?;
            if text.as_ref().is_some_and(|s| s.len() > MESSAGE) {
                return Err(TrapCode::GrowthOperationLimited.into());
            }
            caller.data_mut().port = Port::Acknowledge(text);
            Ok(ACK.len() as u32)
        }
        _ => Err(denied()),
    }
}

fn deliver(mut caller: Caller<'_, State>, ptr: u32) -> Guest<()> {
    let memory = memory(&caller)?;
    match std::mem::replace(&mut caller.data_mut().port, Port::Running) {
        Port::Deliver(data) => memory.write(&mut caller, ptr as usize, &data)?,
        Port::Acknowledge(text) => {
            memory.write(&mut caller, ptr as usize, ACK)?;
            caller.data_mut().port = Port::Done(text);
        }
        _ => return Err(denied()),
    }
    Ok(())
}

fn execute(module: &Module, worker: &[u8], data: Bytes, fuel: &mut u64) -> Guest<Option<String>> {
    let engine = module.engine();
    let limits = StoreLimitsBuilder::new()
        .memory_size(PAGES as usize * 65_536)
        .table_elements(TABLE as usize)
        .instances(1)
        .memories(1)
        .tables(1)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(
        engine,
        State {
            limits,
            port: Port::Start(data),
        },
    );
    store.limiter(|s| &mut s.limits);
    // A trap aborts the command. Return unused fuel only on normal exit.
    store.set_fuel(std::mem::take(fuel).saturating_mul(INTERPRETER_FUEL_PER_UNIT))?;
    // No WASI, real clock, console, module loader, files or network.
    let mut linker = Linker::new(engine);
    linker.func_wrap("env", "__rquickjs_host_now_us", || 0.0_f64)?;
    linker.func_wrap("env", "tessera_log", |_: u32, _: u32| ())?;
    linker.func_wrap("env", "tessera_host", request)?;
    linker.func_wrap("env", "tessera_reply", deliver)?;
    let instance = linker.instantiate_and_start(&mut store, module)?;
    let memory = instance.get_memory(&store, "memory").ok_or_else(denied)?;
    let alloc = instance.get_typed_func::<u32, u32>(&store, "buf_alloc")?;
    let load = instance.get_typed_func::<(u32, u32, u32, u32, u32), u32>(&store, "load")?;
    let name = b"worker.js";
    let name_ptr = alloc.call(&mut store, name.len() as u32)?;
    memory.write(&mut store, name_ptr as usize, name)?;
    // Split the bundled shim before inserting any untrusted source. Explicit
    // separators keep a leading expression or trailing line comment inside it.
    let (start, finish) = SHIM.split_once(SLOT).ok_or_else(denied)?;
    let parts = [
        start.as_bytes(),
        b"\n;\n",
        worker,
        b"\n;\n",
        finish.as_bytes(),
    ];
    let size = parts.iter().map(|part| part.len()).sum::<usize>() as u32;
    let ptr = alloc.call(&mut store, size)?;
    let mut offset = ptr as usize;
    for part in parts {
        memory.write(&mut store, offset, part)?;
        offset += part.len();
    }
    // load evaluates the ES module and drives top-level await to completion.
    // Nothing survives the store, including buffers and pending promises.
    let status = load.call(&mut store, (name_ptr, name.len() as u32, ptr, size, HEAP))?;
    *fuel = store.get_fuel()? / INTERPRETER_FUEL_PER_UNIT;
    match (status, store.into_data().port) {
        (0, Port::Done(text)) => Ok(text),
        (2, _) => Err(TrapCode::GrowthOperationLimited.into()),
        _ => Err(denied()),
    }
}

fn run(worker: &[u8], data: Bytes, fuel: &mut u64, sending: bool) -> Result<Option<String>> {
    if std::str::from_utf8(worker).is_err() || worker.contains(&0) {
        return Err(problem(Exit::Refused, "Invalid JavaScript worker source."));
    }
    let unavailable = || problem(Exit::Disabled, "Not available on this device.");
    let module = interpreter().ok_or_else(unavailable)?;
    let result =
        execute(module, worker, data, fuel).map_err(|error| match error.as_trap_code() {
            Some(TrapCode::OutOfFuel) => {
                problem(Exit::Limit, "Plugin exceeded the execution budget.")
            }
            Some(TrapCode::StackOverflow) => {
                problem(Exit::Limit, "Plugin exceeded the stack limit.")
            }
            Some(TrapCode::GrowthOperationLimited) => {
                problem(Exit::Limit, "Plugin exceeded its memory or output limit.")
            }
            _ => problem(
                Exit::Refused,
                "Plugin failed JavaScript activation or dispatch.",
            ),
        })?;
    if result.is_some() != sending {
        return Err(problem(Exit::Refused, "Invalid JavaScript worker reply."));
    }
    Ok(result)
}

pub(super) fn invoke(
    package: &Package,
    fuel: &mut u64,
    input: Option<&str>,
) -> Result<Option<String>> {
    if input.is_some_and(|s| s.len() > MESSAGE) {
        return Err(problem(Exit::Limit, "Plugin input exceeds 128 KiB."));
    }
    let worker = &package.worker;
    let manifest = &package.manifest;
    let data = Zeroizing::new(serde_json::to_vec(&json!({"ok": {
        "hash": package.hash,
        "plugin": {
            "id": manifest.id, "name": manifest.name, "version": manifest.version,
            "min_app": manifest.min_app, "api": manifest.api, "license": manifest.license,
            "parts": {"worker": "worker.js"},
            "permissions": {
                "required": manifest.permissions.required, "optional": manifest.permissions.optional
            }
        },
        "input": input
    }})).map_err(|_| Exit::Error)?);
    thread::scope(|scope| {
        thread::Builder::new()
            .name("rchat-plugin-js".into())
            .spawn_scoped(scope, || run(worker, data, fuel, input.is_some()))
            .map_err(|_| problem(Exit::Disabled, "Not available on this device."))?
            .join()
            .map_err(|_| problem(Exit::Refused, "The plugin worker stopped."))?
    })
}

#[cfg(test)]
#[path = "js/tests.rs"]
mod tests;
