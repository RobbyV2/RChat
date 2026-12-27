// Inspect resource declarations without instantiating untrusted code. Module.imports()
// alone cannot tell us whether a module defines shared or unbounded linear memory.
const decoder = new TextDecoder('utf-8', { fatal: true })
const allowed = new Set([
  'rchat.host_log',
  'rchat.log',
  'wasi_snapshot_preview1.fd_write',
  'wasi_snapshot_preview1.random_get',
  'wasi_snapshot_preview1.clock_time_get',
  'wasi_snapshot_preview1.proc_exit',
  'wasi_snapshot_preview1.sched_yield',
  'wasi_snapshot_preview1.args_sizes_get',
  'wasi_snapshot_preview1.args_get',
  'wasi_snapshot_preview1.environ_sizes_get',
  'wasi_snapshot_preview1.environ_get',
])

function invalid(): never {
  throw new Error('Unsupported WebAssembly imports, resources or plugin ABI.')
}

export function inspectWasmLimits(bytes: Uint8Array, kind: 'compiler' | 'plugin') {
  if (bytes.length < 8 || ![0, 97, 115, 109, 1, 0, 0, 0].every((b, i) => bytes[i] === b)) invalid()
  const compiler = kind === 'compiler'
  let i = 8
  let end = bytes.length
  let initial = 0
  let tables = 0
  const compilerEntries = new Set(['_start', 'wasi_thread_start'])
  let spawns = false
  const byte = () => {
    if (i >= end) invalid()
    return bytes[i++]
  }
  const u32 = () => {
    let value = 0
    for (let shift = 0; shift <= 28; shift += 7) {
      const b = byte()
      if (shift === 28 && b > 15) invalid()
      value += (b & 127) * 2 ** shift
      if (!(b & 128)) return value
    }
    return invalid()
  }
  const name = () => {
    const n = u32()
    if (n > 128 || i + n > end) invalid()
    const value = decoder.decode(bytes.subarray(i, i + n))
    i += n
    return value
  }
  while (i < bytes.length) {
    end = bytes.length
    const section = byte()
    const size = u32()
    end = i + size
    if (end > bytes.length) invalid()
    if (section === 2) {
      const count = u32()
      if (count > 128) invalid()
      for (let j = 0; j < count; j++) {
        const module = name(),
          field = name(),
          type = byte()
        if (compiler && type === 2 && module === 'env' && field === 'memory' && !initial) {
          if (u32() !== 3) invalid()
          initial = u32()
          const max = u32()
          if (!initial || initial > 4096 || max < 4096) invalid()
        } else {
          if (type !== 0) invalid()
          u32()
          if (module === 'wasi' && field === 'thread-spawn') spawns = true
          if (
            compiler
              ? module !== 'wasi_snapshot_preview1' &&
                !(module === 'wasi' && field === 'thread-spawn')
              : !allowed.has(module + '.' + field)
          )
            invalid()
        }
      }
    } else if (section === 4) {
      if (++tables > 1 || u32() !== 1 || byte() !== 0x70 || u32() !== 1) invalid()
      const min = u32(),
        max = u32()
      if (min > max || max > 65536) invalid()
    } else if (section === 5) {
      if (compiler || initial || u32() !== 1 || u32() !== 1) invalid()
      initial = u32()
      const max = u32()
      if (!initial || initial > max || max > 1024) invalid()
    } else if (section === 7 && compiler) {
      const count = u32()
      if (count > 1024) invalid()
      for (let j = 0; j < count; j++) {
        const field = name()
        if (byte() === 0) compilerEntries.delete(field)
        u32()
      }
    } else if (section === 8 && !compiler) invalid()
    else i = end
    if (i !== end) invalid()
  }
  if (!initial || (compiler && (!spawns || compilerEntries.size))) invalid()
  return initial
}

export async function validatePluginWasm(bytes: Uint8Array) {
  if (typeof WebAssembly === 'undefined') throw new Error('WebAssembly is unavailable here.')
  if (!bytes.length || bytes.length > 16 * 1024 * 1024) invalid()
  inspectWasmLimits(bytes, 'plugin')
  const module = await WebAssembly.compile(bytes.slice())
  const exports = new Map(WebAssembly.Module.exports(module).map(e => [e.name, e.kind]))
  if (
    exports.has('_start') ||
    exports.has('wasi_thread_start') ||
    exports.get('memory') !== 'memory' ||
    !['rchat_plugin_abi', 'rchat_alloc'].every(n => exports.get(n) === 'function') ||
    (exports.get('rchat_on_message') !== 'function' &&
      !['rchat_free', 'rchat_activate', 'rchat_dispatch'].every(n => exports.get(n) === 'function'))
  )
    invalid()
}
