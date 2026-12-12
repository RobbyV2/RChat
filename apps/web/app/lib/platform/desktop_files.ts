// An activation is a number, never a URL or a path. Native confirmation precedes the
// first read. Pass only complete files to the same preview used by the normal picker.
import { desktopInfo, inShell, invoke, listen, observeDesktop, type Invoke } from './desktop'

const MAX = 256 * 1024 * 1024
const CHUNK = 1024 * 1024

export const watchConfigFile = (
  available: (id: number) => void,
  register = listen,
  call = invoke
) => {
  if (!desktopInfo() || !inShell()) return
  let newest = 0
  return observeDesktop(
    {
      event: 'config-file',
      read: () => call('config_pending'),
      accept: id => {
        if (typeof id !== 'number' || !Number.isSafeInteger(id) || id <= newest) return
        newest = id
        available(id)
      },
    },
    register
  )
}

export const dismissConfigFile = (id: number, call = invoke) =>
  call('config_dismiss', { id }).catch(() => {})

export const previewConfigFile = async (
  id: number,
  current: () => boolean,
  call: Invoke = invoke
): Promise<Blob | null> => {
  const invalid = () => new Error('Could not read the settings file')
  try {
    if (!current()) return null
    const size = await call<number | null>('config_preview', { id })
    if (size === null || !current()) return null
    if (!Number.isSafeInteger(size) || size < 5 || size > MAX) throw invalid()
    const parts: BlobPart[] = []
    let remaining = size
    while (remaining > 0) {
      const chunk = await call<ArrayBuffer>('config_chunk', { id })
      if (!current()) return null
      if (!(chunk instanceof ArrayBuffer) || chunk.byteLength !== Math.min(CHUNK, remaining))
        throw invalid()
      parts.push(chunk)
      remaining -= chunk.byteLength
    }
    return new Blob(parts)
  } finally {
    await dismissConfigFile(id, call)
  }
}
