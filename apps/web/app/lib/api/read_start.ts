// Count decoded bytes even if Content-Length is small or missing.
export function byteLimit(max: number, tooLarge = () => new Error()) {
  let received = 0
  return new TransformStream<Uint8Array, Uint8Array>({
    transform(chunk, out) {
      received += chunk.byteLength
      if (received > max) throw tooLarge()
      out.enqueue(chunk)
    },
  })
}

// Keep at most max bytes, then cancel the stream as soon as it exceeds that.
export const readStart = async (body: ReadableStream<Uint8Array>, max: number) => {
  const out = new Uint8Array(max)
  const reader = body.getReader()
  let got = 0
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) return { bytes: out.subarray(0, got), cut: false }
      if (got + value.length > max) {
        out.set(value.subarray(0, max - got), got)
        void reader.cancel().catch(() => {})
        return { bytes: out, cut: true }
      }
      out.set(value, got)
      got += value.length
    }
  } finally {
    reader.releaseLock()
  }
}
