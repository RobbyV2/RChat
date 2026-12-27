/* global TextEncoder, MessageChannel, WebAssembly, URL, Blob, Worker, WorkerGlobalScope */
import { compilerWasi } from './wasi.js'
import { unpackSysroot } from './sysroot.js'

const hash = async bytes =>
  Array.from(new Uint8Array(await globalThis.crypto.subtle.digest('SHA-256', bytes)), b =>
    b.toString(16).padStart(2, '0')
  ).join('')

// Hash the exact inputs visible to this crate, including generated data and prior rlibs.
// The compiler and sysroot are bound by the verified manifest digest.
export async function dependencyKey(pin, command, inputs) {
  const entries = []
  for (const [path, bytes] of inputs)
    if (!path.startsWith('/sysroot/')) entries.push([path, await hash(bytes)])
  return hash(
    new TextEncoder().encode(JSON.stringify([pin, command.args, command.env, entries.sort()]))
  )
}

function runCrate(pool, module, memory, inputs, command) {
  const wasi = compilerWasi(memory, inputs, command)
  const idle = [...pool]
  const ports = new Set()
  let nextId = 1
  let calls = 0
  return new Promise((resolve, reject) => {
    const spawn = (id, arg) => {
      const thread = idle.pop()
      if (!thread || id > 128) throw new Error('Compiler thread limit reached.')
      const signal = new Int32Array(new SharedArrayBuffer(8))
      const { port1, port2 } = new MessageChannel()
      ports.add(port1)
      thread.onerror = event => reject(new Error(event.message || 'Compiler thread failed.'))
      thread.onmessageerror = () => reject(new Error('Compiler thread communication failed.'))
      port1.onmessage = ({ data }) => {
        try {
          if (++calls > 1000000) throw new Error('Compiler I/O limit reached.')
          const { name, args } = data
          if (name === 'exit') {
            if (data.code !== 0)
              throw new Error(wasi.diagnostics() || 'rustc exited with code ' + data.code)
            resolve(wasi.output(command.output))
            return
          }
          if (name === 'trap') throw new Error(wasi.diagnostics() || data.error)
          if (name === 'returned') {
            port1.close()
            ports.delete(port1)
            idle.push(thread)
            return
          }
          let result
          if (name === 'spawn') {
            result = nextId++
            spawn(result, args[0])
          } else {
            if (!Object.hasOwn(wasi.calls, name)) throw new Error('Unsupported compiler import.')
            result = wasi.calls[name](...args)
          }
          Atomics.store(signal, 1, result)
          Atomics.store(signal, 0, 1)
          Atomics.notify(signal, 0)
        } catch (error) {
          reject(error)
        }
      }
      thread.postMessage({ module, memory, id, arg, port: port2, signal }, [port2])
    }
    spawn(0, 0)
  }).finally(() => {
    for (const port of ports) port.close()
    for (const thread of pool) thread.terminate()
  })
}

async function compile({ rustc, sysroot, initial, pin, commands, files, cache }) {
  const module = await WebAssembly.compile(await rustc.arrayBuffer())
  const roots = unpackSysroot(new Uint8Array(await sysroot.arrayBuffer()))
  const libs = new Map()
  const cached = []
  let total = 0
  const script = new URL('./thread.js', import.meta.url)
  const url = URL.createObjectURL(
    new Blob(['import ' + JSON.stringify(script.href)], { type: 'text/javascript' })
  )
  try {
    for (const [index, command] of commands.entries()) {
      const top = index === commands.length - 1
      const inputs = new Map([...roots, ...libs])
      for (const [path, bytes] of files) {
        if (
          top ||
          path.startsWith(command.dir + '/') ||
          (command.generated && path.startsWith(command.generated + '/'))
        )
          inputs.set('/plugin/' + path, bytes)
      }
      const key = top ? null : await dependencyKey(pin, command, inputs)
      const hit = key && cache.get(key)
      let data
      if (hit) {
        try {
          const bytes = new Uint8Array(await hit.body.arrayBuffer())
          if ((await hash(bytes)) === hit.digest) data = bytes
        } catch {
          // Evicted or replaced between sessions. Rebuild from the vendored source.
        }
      }
      globalThis.postMessage({ type: 'progress', index, cached: !!data })
      if (!data) {
        const memory = new WebAssembly.Memory({ initial, maximum: 4096, shared: true })
        const pool = Array.from({ length: 5 }, () => new Worker(url, { type: 'module' }))
        data = await runCrate(pool, module, memory, inputs, command)
      }
      if (top) {
        if (data.byteLength > 16 * 1024 * 1024) throw new Error('Rust plugin exceeds 16 MiB.')
        globalThis.postMessage({ type: 'done', wasm: data, cached }, [data.buffer])
        return
      }
      total += data.byteLength
      if (total > 96 * 1024 * 1024) throw new Error('Rust dependency limit reached.')
      libs.set(command.output, data)
      cached.push([key, new Blob([data]), await hash(data)])
    }
  } finally {
    URL.revokeObjectURL(url)
  }
}

if (typeof WorkerGlobalScope !== 'undefined' && globalThis instanceof WorkerGlobalScope) {
  globalThis.onmessage = event => {
    globalThis.onmessage = null
    compile(event.data).catch(error =>
      globalThis.postMessage({
        type: 'error',
        message: String(error.message || error).slice(0, 32768),
      })
    )
  }
}
