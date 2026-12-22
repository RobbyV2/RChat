const encoder = new TextEncoder()

const crcTable = Uint32Array.from({ length: 256 }, (_, n) => {
  let value = n
  for (let i = 0; i < 8; i++) value = (value >>> 1) ^ (value & 1 ? 0xedb88320 : 0)
  return value
})

const crc32 = (input: Uint8Array) => {
  let value = -1
  for (const byte of input) value = crcTable[(value ^ byte) & 255] ^ (value >>> 8)
  return (value ^ -1) >>> 0
}

const concat = (...parts: Uint8Array[]) => {
  const output = new Uint8Array(parts.reduce((size, part) => size + part.length, 0))
  let offset = 0
  for (const part of parts) {
    output.set(part, offset)
    offset += part.length
  }
  return output
}

export interface PackageEntry {
  readonly name: string
  readonly body: Uint8Array
}

export function writePluginPackage(entries: readonly PackageEntry[]) {
  const local: Uint8Array[] = []
  const central: Uint8Array[] = []
  let offset = 0
  for (const { name, body } of entries) {
    const filename = encoder.encode(name)
    const header = new Uint8Array(30)
    const localView = new DataView(header.buffer)
    localView.setUint32(0, 0x04034b50, true)
    localView.setUint16(4, 20, true)
    localView.setUint32(14, crc32(body), true)
    localView.setUint32(18, body.length, true)
    localView.setUint32(22, body.length, true)
    localView.setUint16(26, filename.length, true)
    const directory = new Uint8Array(46)
    const directoryView = new DataView(directory.buffer)
    directoryView.setUint32(0, 0x02014b50, true)
    directory.set(header.subarray(4), 6)
    directoryView.setUint32(42, offset, true)
    local.push(header, filename, body)
    central.push(directory, filename)
    offset += header.length + filename.length + body.length
  }
  const end = new Uint8Array(22)
  const endView = new DataView(end.buffer)
  endView.setUint32(0, 0x06054b50, true)
  endView.setUint16(8, entries.length, true)
  endView.setUint16(10, entries.length, true)
  endView.setUint32(
    12,
    central.reduce((size, part) => size + part.length, 0),
    true
  )
  endView.setUint32(16, offset, true)
  return concat(...local, ...central, end)
}
