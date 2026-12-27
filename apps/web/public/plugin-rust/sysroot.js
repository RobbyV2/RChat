/* global TextDecoder */
// Accept only the regular files in the release's deterministic ustar sysroot.
export function unpackSysroot(bytes) {
  const files = new Map()
  const decoder = new TextDecoder('utf-8', { fatal: true })
  let at = 0
  while (at + 512 <= bytes.length) {
    const header = bytes.subarray(at, at + 512)
    if (header.every(byte => !byte)) {
      const paths = [...files.keys()]
      if (
        paths.some(path => /\/libcore-[a-f0-9]+\.rlib$/.test(path)) &&
        paths.some(path => /\/libstd-[a-f0-9]+\.rlib$/.test(path)) &&
        bytes.length >= at + 1024 &&
        bytes.length % 512 === 0 &&
        bytes.subarray(at).every(byte => !byte)
      )
        return files
      break
    }
    const field = (pos, n) => decoder.decode(header.subarray(pos, pos + n)).split('\0')[0]
    const prefix = field(345, 155)
    const name = (prefix ? prefix + '/' : '') + field(0, 100)
    const size = field(124, 12).trim()
    const sum = header.reduce((a, b, i) => a + (i >= 148 && i < 156 ? 32 : b), 0)
    const path = '/sysroot/' + name
    at += 512
    if (
      field(257, 6) !== 'ustar' ||
      ![0, 48].includes(header[156]) ||
      !/^[0-7]+$/.test(size) ||
      sum !== parseInt(field(148, 8), 8) ||
      !name.startsWith('lib/rustlib/wasm32-wasip1/') ||
      name.split('/').some(s => !/^[a-zA-Z0-9_+.-]+$/.test(s) || s.endsWith('.')) ||
      files.size >= 512 ||
      files.has(path)
    )
      break
    const n = parseInt(size, 8)
    if (at + n > bytes.length) break
    files.set(path, bytes.subarray(at, at + n))
    at += Math.ceil(n / 512) * 512
  }
  throw new Error('Invalid Rust sysroot archive.')
}
