/* global WebAssembly */
// Only the pinned compiler is instantiated here. Its threads share linear memory,
// while the process worker serializes synchronous WASI calls to the virtual files.
globalThis.onmessage = async ({ data: { module, memory, id, arg, port, signal } }) => {
  const call = (name, ...args) => {
    Atomics.store(signal, 0, 0)
    port.postMessage({ name, args })
    if (Atomics.wait(signal, 0, 0, 60000) === 'timed-out')
      throw new Error('Compiler I/O timed out.')
    return Atomics.load(signal, 1)
  }
  const sleep = new Int32Array(new SharedArrayBuffer(4))
  const exit = new Error()
  const wasi = {
    proc_exit(code) {
      port.postMessage({ name: 'exit', code })
      throw exit
    },
    sched_yield: () => 0,
    // A clock subscription sleeps on this thread, leaving the file broker free.
    poll_oneoff(ptr, out, n, count) {
      const view = new DataView(memory.buffer)
      if (n !== 1 || view.getUint8(ptr + 8) !== 0) return 52
      let ms = Number(view.getBigUint64(ptr + 24, true)) / 1e6
      if (view.getUint16(ptr + 40, true) & 1)
        ms -= view.getUint32(ptr + 16, true) === 0 ? Date.now() : globalThis.performance.now()
      if (ms > 0) Atomics.wait(sleep, 0, 0, Math.min(ms, 60000))
      view.setBigUint64(out, view.getBigUint64(ptr, true), true)
      view.setUint32(out + 8, 0, true)
      view.setUint32(count, 1, true)
      return 0
    },
  }
  try {
    for (const { name, module: namespace } of WebAssembly.Module.imports(module))
      if (namespace === 'wasi_snapshot_preview1' && !Object.hasOwn(wasi, name))
        wasi[name] = (...args) => call(name, ...args)
    const instance = await WebAssembly.instantiate(module, {
      env: { memory },
      wasi: { 'thread-spawn': value => call('spawn', value) },
      wasi_snapshot_preview1: wasi,
    })
    if (id === 0) instance.exports._start()
    else instance.exports.wasi_thread_start(id, arg)
    port.postMessage({ name: id === 0 ? 'exit' : 'returned', code: 0 })
  } catch (error) {
    if (error !== exit) port.postMessage({ name: 'trap', error: String(error).slice(0, 1024) })
  } finally {
    port.close()
  }
}
