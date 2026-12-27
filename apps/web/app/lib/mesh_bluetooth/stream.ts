import { ready } from '../crypto/load'
import { ConfigRead, type Observation } from '../mesh_serial/config'
import { configRequest } from '../mesh_serial/frames'
import { deadline, wait, type Radio } from './gatt'

// A config query has a single deadline. An explicitly enabled listener can
// sit idle until cancelled, but each of its GATT calls still has a deadline.
type Operation = { id: number } | { release: AbortSignal }

export async function drain(
  { to, from, count }: Radio,
  lifetime: AbortSignal,
  operation: Operation,
  accept: (bytes: Uint8Array) => boolean
) {
  const release = 'release' in operation ? operation.release : undefined
  if (release?.aborted) return
  async function step<T>(start: (signal: AbortSignal) => Promise<T>) {
    const limit = release && deadline(lifetime)
    const signal = limit?.signal ?? lifetime
    try {
      return await wait(signal, () => start(signal))
    } finally {
      limit?.done()
    }
  }

  // FromNum is only a hint. One reader drains immediately, then sleeps on
  // empty reads unless another notification arrived during the read.
  let revision = 0
  let wake: (() => void) | undefined
  const notify = () => {
    revision++
    wake?.()
  }
  let active = false
  async function stop() {
    active = false
    await count.stopNotifications()
  }
  let left = 512 * 1024
  let reads = 0
  count.addEventListener('characteristicvaluechanged', notify)
  release?.addEventListener('abort', notify, { once: true })
  try {
    await step(async signal => {
      await count.startNotifications()
      if (signal.aborted) await stop()
      else active = true
    })
    if ('id' in operation) {
      // GATT carries one raw protobuf per value. Omit the serial header.
      const request = configRequest(operation.id).subarray(4)
      await step(() => to.writeValueWithResponse(request))
    }
    while (!release?.aborted) {
      if (++reads > 8192) throw new Error('Too many Meshtastic Bluetooth reads.')
      const before = revision
      const state = await step(async signal => {
        const view = await from.readValue()
        const frame = new Uint8Array(view.buffer, view.byteOffset, view.byteLength)
        try {
          signal.throwIfAborted()
          if (release?.aborted) return 'done'
          if (!frame.length) return 'empty'
          left -= frame.length
          if (frame.length > 512 || left < 0)
            throw new Error('The Meshtastic Bluetooth response was too large.')
          return accept(frame) ? 'done' : 'more'
        } finally {
          frame.fill(0)
        }
      })
      if (state === 'done') break
      if (state === 'empty' && before === revision) {
        const next = Promise.withResolvers<void>()
        wake = next.resolve
        await wait(lifetime, () => next.promise)
        wake = undefined
      }
    }
    // A clean listener stop must finish before the next query or send.
    await step(stop)
    lifetime.throwIfAborted()
  } finally {
    release?.removeEventListener('abort', notify)
    count.removeEventListener('characteristicvaluechanged', notify)
    if (active) void stop().catch(() => {})
  }
}

export async function observe(radio: Radio, signal: AbortSignal) {
  await wait(signal, () => ready())
  // Odd, as in the serial connector, to request the full NodeInfo list.
  const id = (crypto.getRandomValues(new Uint32Array(1))[0] | 1) >>> 0
  const config = new ConfigRead(id)
  let result: Observation | undefined
  try {
    await drain(radio, signal, { id }, frame => {
      result = config.accept(frame)
      return !!result
    })
    if (!result) throw new Error('Incomplete Meshtastic configuration.')
    result.node.link = 'Bluetooth'
    return result
  } catch (error) {
    result?.clearFingerprint()
    throw error
  } finally {
    config.clear()
  }
}
