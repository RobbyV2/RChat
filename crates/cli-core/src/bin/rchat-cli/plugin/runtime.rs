//! One-shot rchat-1 calls. Each module gets a fresh interpreter, memory and
//! worker. The only input is the text explicitly provided to the root plugin.
use super::{
    Exit, Installed, Package, Result, Store,
    dependencies::Plan,
    problem,
    wasm::{self, Dispatch},
};
use std::thread;
use wasmi::{
    Caller, Config, EnforcedLimits, Engine, Error, Instance, Linker, Memory, Module,
    Store as WasmStore, StoreLimits, StoreLimitsBuilder, TrapCode,
};

pub(super) const MESSAGE: usize = 128 * 1024;
// One budget for the whole command, including initialization, allocators,
// cleanup and dependencies. No guest call ever replenishes the budget.
pub(super) const FUEL: u64 = 5_000_000;
type Guest<T> = std::result::Result<T, Error>;

fn engine() -> Engine {
    let mut config = Config::default();
    config
        .consume_fuel(true)
        .enforced_limits(EnforcedLimits::strict())
        .set_max_recursion_depth(128)
        .set_max_stack_height(512 * 1024)
        .ignore_custom_sections(true);
    Engine::new(&config)
}

pub(crate) fn wasm_available() -> bool {
    Module::new(&engine(), b"\0asm\x01\0\0\0".as_slice()).is_ok()
}

fn empty_sizes(mut caller: Caller<'_, StoreLimits>, count: u32, size: u32) -> Guest<u32> {
    let memory = caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .ok_or_else(|| Error::new("memory"))?;
    memory.write(&mut caller, count as usize, &[0; 4])?;
    memory.write(&mut caller, size as usize, &[0; 4])?;
    Ok(0)
}

// No WASI context, inherited streams, environment, clock, randomness or
// preopened directories. In particular proc_exit can only trap the guest.
fn linker(engine: &Engine) -> Guest<Linker<StoreLimits>> {
    const WASI: &str = "wasi_snapshot_preview1";
    const BADF: u32 = 8;
    const NOSYS: u32 = 52;
    let mut linker = Linker::new(engine);
    linker.func_wrap("rchat", "host_log", |_: u32, _: u32| ())?;
    linker.func_wrap("rchat", "log", |_: u32, _: u32, _: u32| ())?;
    for name in ["args_sizes_get", "environ_sizes_get"] {
        linker.func_wrap(WASI, name, empty_sizes)?;
    }
    for name in ["args_get", "environ_get"] {
        linker.func_wrap(WASI, name, |_: u32, _: u32| 0u32)?;
    }
    linker.func_wrap(WASI, "sched_yield", || 0u32)?;
    linker.func_wrap(WASI, "fd_write", |_: u32, _: u32, _: u32, _: u32| BADF)?;
    linker.func_wrap(WASI, "random_get", |_: u32, _: u32| NOSYS)?;
    linker.func_wrap(WASI, "clock_time_get", |_: u32, _: u64, _: u32| NOSYS)?;
    linker.func_wrap(WASI, "proc_exit", |code: i32| -> Guest<()> {
        Err(Error::i32_exit(code))
    })?;
    Ok(linker)
}

struct Worker {
    store: WasmStore<StoreLimits>,
    instance: Instance,
    memory: Memory,
}

impl Worker {
    fn start(bytes: &[u8], fuel: u64) -> Guest<Self> {
        let engine = engine();
        let module = Module::new(&engine, bytes)?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(wasm::PAGES as usize * 65_536)
            .table_elements(wasm::TABLE as usize)
            .instances(1)
            .memories(1)
            .tables(1)
            .trap_on_grow_failure(true)
            .build();
        let mut store = WasmStore::new(&engine, limits);
        store.limiter(|limits| limits);
        store.set_fuel(fuel)?;
        let instance = linker(&engine)?.instantiate_and_start(&mut store, &module)?;
        let memory = instance
            .get_memory(&store, "memory")
            .ok_or_else(|| Error::new("memory"))?;
        if let Some(init) = instance.get_func(&store, "_initialize") {
            init.typed::<(), ()>(&store)?.call(&mut store, ())?;
        }
        let abi = instance.get_typed_func::<(), u32>(&store, "rchat_plugin_abi")?;
        if abi.call(&mut store, ())? != 1 {
            return Err(Error::new("ABI"));
        }
        if let Some(activate) = instance.get_func(&store, "rchat_activate") {
            if let Ok(start) = activate.typed::<(), ()>(&store) {
                start.call(&mut store, ())?;
            } else if activate.typed::<(), u32>(&store)?.call(&mut store, ())? != 0 {
                return Err(Error::new("activation"));
            }
        }
        Ok(Self {
            store,
            instance,
            memory,
        })
    }

    fn alloc(&mut self, length: u32) -> Guest<u32> {
        let alloc = self
            .instance
            .get_typed_func::<u32, u32>(&self.store, "rchat_alloc")?;
        let ptr = alloc.call(&mut self.store, length)?;
        if ptr == 0 {
            return Err(Error::new("allocation"));
        }
        Ok(ptr)
    }

    fn free(&mut self, ptr: u32, length: u32) -> Guest<()> {
        if let Some(free) = self.instance.get_func(&self.store, "rchat_free") {
            free.typed::<(u32, u32), ()>(&self.store)?
                .call(&mut self.store, (ptr, length))?;
        }
        Ok(())
    }

    fn dispatch(&mut self, kind: Dispatch, input: &str) -> Guest<String> {
        let len = input.len() as u32;
        let ptr = self.alloc(len)?;
        self.memory
            .write(&mut self.store, ptr as usize, input.as_bytes())?;
        let result = match kind {
            Dispatch::Message => {
                let call = self
                    .instance
                    .get_typed_func::<(u32, u32), u64>(&self.store, "rchat_on_message")?;
                let packed = call.call(&mut self.store, (ptr, len))?;
                let out = (packed >> 32) as u32;
                let size = packed as u32;
                if size as usize > MESSAGE {
                    return Err(Error::new("output length"));
                }
                let mut data = vec![0; size as usize];
                self.memory.read(&self.store, out as usize, &mut data)?;
                if out != 0 && out != ptr {
                    self.free(out, size)?;
                }
                String::from_utf8(data).map_err(|_| Error::new("UTF-8"))?
            }
            Dispatch::Sdk => {
                // The current Rust SDK returns its repr(C) DispatchResult
                // indirectly through an eight-byte result pointer on wasm32.
                let out = self.alloc(8)?;
                let call = self
                    .instance
                    .get_typed_func::<(u32, u32, u32), ()>(&self.store, "rchat_dispatch")?;
                call.call(&mut self.store, (out, ptr, len))?;
                let mut data = [0; 8];
                self.memory.read(&self.store, out as usize, &mut data)?;
                self.free(out, 8)?;
                let [a, b, c, d, e, f, g, h] = data;
                let status = u32::from_le_bytes([a, b, c, d]);
                let length = u32::from_le_bytes([e, f, g, h]);
                serde_json::json!({"status":status,"length":length}).to_string()
            }
            Dispatch::Event => {
                let call = self
                    .instance
                    .get_typed_func::<(u32, u64, u32, u32), u32>(&self.store, "rchat_dispatch")?;
                call.call(&mut self.store, (1, 1, ptr, len))?.to_string()
            }
        };
        self.free(ptr, len)?;
        Ok(result)
    }
}

fn failure(error: Error) -> Exit {
    match error.as_trap_code() {
        Some(TrapCode::OutOfFuel | TrapCode::StackOverflow | TrapCode::GrowthOperationLimited) => {
            problem(Exit::Limit, "Plugin exceeded the execution budget.")
        }
        _ => problem(
            Exit::Refused,
            "Plugin failed WebAssembly activation or dispatch.",
        ),
    }
}

fn invoke(package: &Package, fuel: &mut u64, input: Option<&str>) -> Result<Option<String>> {
    let Some((kind, bytes)) = package.wasm.as_ref() else {
        return super::js::invoke(package, fuel, input);
    };
    if !wasm_available() {
        return Err(problem(
            Exit::Disabled,
            "WebAssembly is unavailable on this device.",
        ));
    }
    thread::scope(|scope| {
        thread::Builder::new()
            .name("rchat-plugin".into())
            .spawn_scoped(scope, || -> Guest<_> {
                let mut worker = Worker::start(bytes, *fuel)?;
                let output = input.map(|s| worker.dispatch(*kind, s)).transpose()?;
                *fuel = worker.store.get_fuel()?;
                Ok(output)
            })
            .map_err(|_| problem(Exit::Disabled, "Not available on this device."))?
            .join()
            .map_err(|_| problem(Exit::Refused, "The plugin worker stopped."))?
            .map_err(failure)
    })
}

pub(super) fn execute(
    store: &Store<'_>,
    item: &Installed,
    plan: &Plan,
    input: Option<&str>,
) -> Result<Option<String>> {
    plan.check(item, input.is_some())?;
    if input.is_some_and(|s| s.len() > MESSAGE) {
        return Err(problem(Exit::Limit, "Plugin input exceeds 128 KiB."));
    }
    let mut fuel = FUEL;
    for dep in &plan.order {
        let current = store.get(&dep.id)?;
        if current.package.hash != dep.hash
            || current.grants != dep.grants
            || current.enabled.as_ref() != Some(&dep.pin)
        {
            return Err(problem(
                Exit::Conflict,
                "Plugin dependencies changed. Review them again.",
            ));
        }
        invoke(&current.package, &mut fuel, None)?;
    }
    invoke(&item.package, &mut fuel, input)
}
