/* global TextEncoder, TextDecoder */
// WASI Preview 1 for the compiler alone. One virtual file system per invocation,
// no host descriptors, links, native environment, process or network access.
const encoder = new TextEncoder()
const decoder = new TextDecoder('utf-8', { fatal: true })
const MiB = 1024 * 1024
const BADF = 8,
  INVAL = 28,
  NOENT = 44,
  NOSYS = 52,
  ROFS = 69

export function compilerWasi(memory, inputs, { args, env }) {
  const nodes = new Map()
  const descriptors = new Map()
  let nextFd = 4
  let reserved = 0
  let log = ''
  function add(path, data, writable = false) {
    if (nodes.size >= 16384 || path.length > 1024) throw new Error('Too many compiler files.')
    const node = { path, data, writable, ino: BigInt(nodes.size + 1), size: data?.length ?? 0 }
    nodes.set(path, node)
    return node
  }
  const root = add('/')
  for (const [path, bytes] of inputs) {
    for (let i = path.indexOf('/', 1); i !== -1; i = path.indexOf('/', i + 1)) {
      const parent = path.slice(0, i)
      if (!nodes.has(parent)) add(parent)
      if (nodes.get(parent).data) throw new Error('Conflicting compiler paths.')
    }
    if (nodes.has(path)) throw new Error('Duplicate compiler input.')
    add(path, bytes)
  }
  if (!nodes.has('/out')) add('/out')
  descriptors.set(3, { node: root })
  for (let fd = 0; fd < 3; fd++)
    descriptors.set(fd, { node: { data: new Uint8Array(), ino: 0n, size: 0 }, position: 0 })
  const view = () => new DataView(memory.buffer)
  const bytes = (ptr, size) => new Uint8Array(memory.buffer, ptr, size)
  const u32 = (ptr, value) => view().setUint32(ptr, value, true)
  const u64 = (ptr, value) => view().setBigUint64(ptr, BigInt(value), true)
  const pathAt = (fd, ptr, len) => {
    const dir = descriptors.get(fd)?.node
    if (!dir || dir.data || len > 1024) throw new Error('Invalid compiler path.')
    const pieces = dir.path.split('/').filter(Boolean)
    for (const part of decoder.decode(bytes(ptr, len).slice()).split('/')) {
      if (part === '..') {
        if (!pieces.pop()) throw new Error('Invalid compiler path.')
      } else if (part && part !== '.') pieces.push(part)
    }
    return '/' + pieces.join('/')
  }
  const mutable = path =>
    path.startsWith('/out/') || !/^\/(?:plugin|sysroot|out)(?:\/|$)/.test(path)
  const kind = node => (node.data ? 4 : 3)
  function stat(node, ptr) {
    if (!node) return NOENT
    bytes(ptr, 64).fill(0)
    u64(ptr + 8, node.ino)
    u32(ptr + 16, kind(node))
    u64(ptr + 24, 1)
    u64(ptr + 32, node.size)
    return 0
  }
  function resize(node, size) {
    if (!Number.isSafeInteger(size) || size < 0 || size > 64 * MiB)
      throw new Error('Compiler file exceeds 64 MiB.')
    if (size > node.data.length) {
      const capacity = Math.min(64 * MiB, Math.max(size, node.data.length * 2, 4096))
      reserved += capacity - node.data.length
      if (reserved > 128 * MiB) throw new Error('Compiler scratch space exhausted.')
      const next = new Uint8Array(capacity)
      next.set(node.data.subarray(0, node.size))
      node.data = next
    }
    if (size < node.size) node.data.fill(0, size, node.size)
    node.size = size
  }
  function io(fd, vec, count, result, write, at) {
    const file = descriptors.get(fd)
    if (!file?.node.data || count > 1024) return BADF
    const node = file.node
    let pos = at === undefined ? file.position : Number(at)
    let total = 0
    for (let i = 0; i < count; i++) {
      const base = vec + i * 8
      const buffer = bytes(view().getUint32(base, true), view().getUint32(base + 4, true))
      let n = buffer.length
      if (write) {
        if (fd === 1 || fd === 2) {
          if (log.length < 32768)
            log += new TextDecoder().decode(buffer.subarray(0, 32768 - log.length).slice())
        } else {
          if (!node.writable) return ROFS
          if (pos + n > node.size) resize(node, pos + n)
          node.data.set(buffer, pos)
        }
      } else {
        n = Math.max(0, Math.min(buffer.length, node.size - pos))
        buffer.set(node.data.subarray(pos, pos + n))
      }
      pos += n
      total += n
      if (n < buffer.length) break
    }
    if (at === undefined) file.position = pos
    u32(result, total)
    return 0
  }
  const strings = (key, values) => {
    const data = values.map(s => encoder.encode(s + '\0'))
    return {
      [key + '_sizes_get'](n, size) {
        u32(n, data.length)
        u32(
          size,
          data.reduce((a, b) => a + b.length, 0)
        )
        return 0
      },
      [key + '_get'](pointers, ptr) {
        for (const value of data) {
          u32(pointers, ptr)
          bytes(ptr, value.length).set(value)
          pointers += 4
          ptr += value.length
        }
        return 0
      },
    }
  }
  const calls = {
    ...strings('args', args),
    ...strings('environ', env),
    random_get(ptr, len) {
      if (len > 65536) return INVAL
      bytes(ptr, len).set(globalThis.crypto.getRandomValues(new Uint8Array(len)))
      return 0
    },
    clock_time_get(id, precision, ptr) {
      u64(ptr, Math.round((id === 0 ? Date.now() : globalThis.performance.now()) * 1e6))
      return 0
    },
    fd_prestat_get(fd, ptr) {
      if (fd !== 3) return BADF
      u32(ptr, 0)
      u32(ptr + 4, 1)
      return 0
    },
    fd_prestat_dir_name(fd, ptr, len) {
      if (fd !== 3 || len < 1) return BADF
      bytes(ptr, 1)[0] = 47
      return 0
    },
    fd_fdstat_get(fd, ptr) {
      const file = descriptors.get(fd)
      if (!file) return BADF
      bytes(ptr, 24).fill(0)
      u32(ptr, fd < 3 ? 2 : kind(file.node))
      u64(ptr + 8, 0x3fffffff)
      u64(ptr + 16, 0x3fffffff)
      return 0
    },
    fd_fdstat_set_flags: () => NOSYS,
    fd_filestat_get: (fd, ptr) => stat(descriptors.get(fd)?.node, ptr),
    fd_filestat_set_size(fd, size) {
      const node = descriptors.get(fd)?.node
      if (!node?.writable || !node.data) return ROFS
      resize(node, Number(size))
      return 0
    },
    path_filestat_get: (fd, flags, p, n, out) => stat(nodes.get(pathAt(fd, p, n)), out),
    path_open(fd, flags, p, n, oflags, rights, inheriting, fdflags, out) {
      const path = pathAt(fd, p, n)
      let node = nodes.get(path)
      if (!node) {
        if (!(oflags & 1)) return NOENT
        if (!mutable(path)) return ROFS
        node = add(path, new Uint8Array(), true)
      } else if ((oflags & 5) === 5) return 20
      if (oflags & 2 && node.data) return 54
      if (oflags & 8) {
        if (!node.writable || !node.data) return ROFS
        resize(node, 0)
      }
      if (descriptors.size >= 512) return 33
      descriptors.set(nextFd, { node, position: fdflags & 1 ? node.size : 0 })
      u32(out, nextFd++)
      return 0
    },
    fd_close: fd => (descriptors.delete(fd) ? 0 : BADF),
    fd_seek(fd, offset, whence, out) {
      const file = descriptors.get(fd)
      if (!file?.node.data) return BADF
      const pos =
        Number(offset) + (whence === 2 ? file.node.size : whence === 1 ? file.position : 0)
      if (pos < 0 || !Number.isSafeInteger(pos)) return INVAL
      file.position = pos
      u64(out, pos)
      return 0
    },
    fd_read: (fd, p, n, out) => io(fd, p, n, out, false),
    fd_pread: (fd, p, n, offset, out) => io(fd, p, n, out, false, offset),
    fd_write: (fd, p, n, out) => io(fd, p, n, out, true),
    fd_readdir(fd, ptr, len, cookie, out) {
      const node = descriptors.get(fd)?.node
      if (!node || node.data) return BADF
      const prefix = node.path === '/' ? '/' : node.path + '/'
      let written = 0,
        index = 0
      for (const [path, entry] of nodes) {
        if (path === prefix || !path.startsWith(prefix) || path.indexOf('/', prefix.length) !== -1)
          continue
        if (++index <= cookie) continue
        if (written + 24 > len) {
          written = len
          break
        }
        const name = encoder.encode(path.slice(prefix.length))
        u64(ptr + written, index)
        u64(ptr + written + 8, entry.ino)
        u32(ptr + written + 16, name.length)
        u32(ptr + written + 20, kind(entry))
        written += 24
        const copy = Math.min(name.length, len - written)
        bytes(ptr + written, copy).set(name.subarray(0, copy))
        written += copy
        if (written === len) break
      }
      u32(out, written)
      return 0
    },
    path_create_directory(fd, p, n) {
      const path = pathAt(fd, p, n)
      if (nodes.has(path)) return 20
      if (!mutable(path)) return ROFS
      add(path, undefined, true)
      return 0
    },
    path_rename(fd, p, n, fd2, p2, n2) {
      const old = pathAt(fd, p, n),
        path = pathAt(fd2, p2, n2)
      const node = nodes.get(old)
      if (!node) return NOENT
      if (!node.writable || !mutable(path)) return ROFS
      nodes.delete(old)
      node.path = path
      nodes.set(path, node)
      return 0
    },
    path_unlink_file(fd, p, n) {
      const path = pathAt(fd, p, n)
      if (!nodes.has(path)) return NOENT
      if (!nodes.get(path).writable) return ROFS
      nodes.delete(path)
      return 0
    },
    path_remove_directory: (fd, p, n) => calls.path_unlink_file(fd, p, n),
    path_link: () => NOSYS,
    path_readlink: () => INVAL,
  }
  return {
    calls,
    diagnostics: () => log.trim(),
    output(path) {
      const node = nodes.get(path)
      if (!node?.writable || !node.size) throw new Error('rustc produced no output for ' + path)
      return node.data.slice(0, node.size)
    },
  }
}
