// Keep at most max bytes, then cancel the stream as soon as it exceeds that.
export const readStart = async (body: ReadableStream<Uint8Array>, max: number) => {
  const reader = body.getReader()
  const out = new Uint8Array(max)
  let got = 0
  let cut = false
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      const room = max - got
      out.set(value.subarray(0, room), got)
      got += Math.min(room, value.length)
      if (value.length > room) {
        cut = true
        break
      }
    }
  } finally {
    if (cut) await reader.cancel().catch(() => {})
    reader.releaseLock()
  }
  return { bytes: out.subarray(0, got), cut }
}
