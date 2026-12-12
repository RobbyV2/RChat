import type { FileSink, Sharing } from './sharing'

export const MAX_BUFFERED_SAVE = 2 ** 31 - 1

// Browsers without streaming file handles offer the finished Blob for download.
export function bufferedFile(
  save: Sharing['saveBlob'],
  name: string,
  mime: string,
  limit = MAX_BUFFERED_SAVE
): FileSink {
  const parts: Blob[] = []
  let bytes = 0
  let ended = false
  return {
    async write(chunk) {
      if (ended) throw new Error('File is closed')
      bytes += chunk.byteLength
      if (bytes > limit) throw new Error('Choose fewer messages to save on this device.')
      parts.push(new Blob([chunk.slice()]))
    },
    async close() {
      if (ended) throw new Error('File is closed')
      ended = true
      const blob = new Blob(parts, { type: mime })
      parts.length = 0
      if (!save(name, blob)) throw new Error('Could not save the file')
    },
    async abort() {
      ended = true
      parts.length = 0
    },
  }
}

export const startFile = (sharing: Sharing, name: string, mime: string) =>
  sharing.saveStream
    ? sharing.saveStream(name, mime)
    : Promise.resolve(bufferedFile(sharing.saveBlob, name, mime))

// Do not commit after a session switch, a cancellation or a failed last write.
export async function saveStream<T>(
  out: FileSink,
  signal: AbortSignal,
  run: (write: FileSink['write']) => Promise<T>
) {
  try {
    signal.throwIfAborted()
    const result = await run(async bytes => {
      signal.throwIfAborted()
      await out.write(bytes)
    })
    signal.throwIfAborted()
    await out.close()
    return result
  } catch (error) {
    await out.abort().catch(() => {})
    throw error
  }
}
