const reserved = /^(?:com[1-9¹²³]|lpt[1-9¹²³]|con|aux|prn|nul|conin\$|conout\$)(?: *\.|$)/iu
const forbidden = /[<>:"/\\|?*\p{Cc}\p{Cs}\p{Bidi_Control}]/gu
const utf8 = new TextEncoder()

// Keep space for extensions on filesystems that count UTF-8 bytes.
function clip(value: string, suffix: string) {
  let bytes = utf8.encode(suffix).byteLength
  let out = ''
  for (const ch of value) {
    bytes += utf8.encode(ch).byteLength
    if (bytes > 220 || out.length + ch.length + suffix.length > 100) break
    out += ch
  }
  return (out.replace(/[. ]+$/u, '') || '_') + suffix
}

export const portable = (value: string) => {
  let name = value
    .normalize('NFC')
    .replace(forbidden, '_')
    .trim()
    .replace(/^[. ]+/u, '')
  if (reserved.test(name)) name = '_' + name
  return clip(name, '')
}

export function exportNames() {
  const used = new Set<string>()
  const next = new Map<string, number>()
  return (value: string) => {
    const base = portable(value)
    const key = base.toUpperCase()
    let n = next.get(key) ?? 1
    let name: string
    do {
      name = clip(base, n === 1 ? '' : '-' + n)
      n++
    } while (used.has(name.toUpperCase()))
    used.add(name.toUpperCase())
    next.set(key, n)
    return name
  }
}

export const entryKey = (name: string) => {
  if (
    !name ||
    name.length > 1024 ||
    name !== name.normalize('NFC') ||
    name
      .split('/')
      .some(
        part =>
          !part ||
          part === '.' ||
          part === '..' ||
          /[. ]$/u.test(part) ||
          reserved.test(part) ||
          part.replace(forbidden, '') !== part ||
          utf8.encode(part).length > 255
      )
  )
    throw new Error('Unsafe archive name')
  return name.toUpperCase().normalize('NFC')
}
