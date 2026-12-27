// Web Serial link for a user-selected, already configured Meshtastic node.
// No port discovery or node configuration writes. Only a separately
// approved peer transmission can emit a packet.
import type { MeshConnector, MeshLink, MeshNode } from './mesh'
import { ready } from './crypto/load'
import { ConfigRead, verifyConsent, verifyReading, type Observation } from './mesh_serial/config'
import { configRequest, SerialInput } from './mesh_serial/frames'
import { approvedPacket, incomingPacket, type PeerTransmission } from './mesh_serial/peer'
import { time } from './platform/time'

interface Port {
  open(options: { baudRate: number }): Promise<void>
  close(): Promise<void>
  readonly readable: ReadableStream<Uint8Array> | null
  readonly writable: WritableStream<Uint8Array> | null
}

interface Serial {
  requestPort(): Promise<Port>
}

const mqtt = new WeakMap<MeshLink, boolean>()
export const meshSerialMqtt = (link: MeshLink): boolean | undefined => mqtt.get(link)

const closed = () => new Error('The Meshtastic node was disconnected.')

// Limit both bytes and time, including unframed boot logs and unrelated
// packets. Listening for radio traffic requires a separate user action.
async function observe(
  input: SerialInput,
  writer: WritableStreamDefaultWriter<Uint8Array>,
  signal: AbortSignal
): Promise<Observation> {
  // Avoid the reserved even ID for an abbreviated config without NodeInfo.
  const id = (crypto.getRandomValues(new Uint32Array(1))[0] | 1) >>> 0
  const config = new ConfigRead(id)
  let left = 512 * 1024
  try {
    signal.throwIfAborted()
    await ready()
    signal.throwIfAborted()
    await writer.write(configRequest(id))
    for (;;) {
      signal.throwIfAborted()
      const frame = await input.next(signal)
      try {
        left -= frame.length
        if (left < 0) throw new Error('The Meshtastic configuration was too large.')
        const result = config.accept(frame)
        if (result) return result
      } finally {
        frame.fill(0)
      }
    }
  } finally {
    config.clear()
  }
}

function selected(port: Port, lifetime: AbortSignal): MeshLink {
  if (!port.readable || !port.writable) throw closed()
  const reader = port.readable.getReader()
  const input = new SerialInput(reader)
  let writer: WritableStreamDefaultWriter<Uint8Array>
  try {
    writer = port.writable.getWriter()
  } catch (error) {
    reader.releaseLock()
    throw error
  }
  let first: Observation | undefined
  let busy = false
  let approved = false
  const stopped = new AbortController()

  const close = () => {
    if (stopped.signal.aborted) return
    lifetime.removeEventListener('abort', close)
    stopped.abort()
    input.clear()
    mqtt.delete(link)
    first?.clearFingerprint()
    first = undefined
    void Promise.allSettled([reader.cancel(), writer.abort()]).then(async () => {
      reader.releaseLock()
      writer.releaseLock()
      await port.close().catch(() => {})
    })
  }

  async function read(signal: AbortSignal, request?: PeerTransmission): Promise<MeshNode> {
    if (stopped.signal.aborted) throw closed()
    if (busy) throw new Error('Already reading the node.')
    busy = true
    const limit = time().deadline(30_000)
    const until = AbortSignal.any([stopped.signal, signal, limit])
    let abort: () => void
    const cancelled = new Promise<never>((_, reject) => {
      abort = () => reject(limit.aborted ? new Error('The node did not answer in time.') : closed())
      until.addEventListener('abort', abort, { once: true })
    })
    try {
      const next = await Promise.race([observe(input, writer, until), cancelled])
      try {
        until.throwIfAborted()
        if (first) verifyReading(first, next)
        else first = next
        if (request) {
          const packet = await approvedPacket(request, next, until)
          until.throwIfAborted()
          await Promise.race([
            writer.write(
              Uint8Array.of(0x94, 0xc3, packet.length >> 8, packet.length & 255, ...packet)
            ),
            cancelled,
          ])
        }
        mqtt.set(link, next.mqtt)
        return { ...next.node }
      } finally {
        if (first !== next) next.clearFingerprint()
      }
    } catch (error) {
      close()
      throw error
    } finally {
      until.removeEventListener('abort', abort!)
      busy = false
    }
  }

  const link: MeshLink = {
    read: signal => read(signal),
    async setup(node, changes, signal) {
      signal.throwIfAborted()
      if (!first) throw new Error('Read the selected node before pairing.')
      verifyConsent(first, node, changes)
      // The secondary channel must already exist. Verify it, the identity,
      // license, preset and MQTT privacy setting again after approval.
      const verified = await read(signal)
      approved = true
      return verified
    },
    peer: {
      async send(request, signal) {
        if (!approved || !first) throw closed()
        await read(signal, request)
      },
      async listen(receive, signal) {
        if (!approved || busy || !first) throw closed()
        busy = true
        const until = AbortSignal.any([signal, stopped.signal])
        try {
          while (!until.aborted) {
            const bytes = await input.next(until)
            try {
              if (until.aborted || !first) break
              const frame = incomingPacket(bytes, first)
              if (frame) receive(frame)
            } finally {
              bytes.fill(0)
            }
          }
        } catch (error) {
          if (!signal.aborted) {
            close()
            throw error
          }
        } finally {
          busy = false
        }
      },
    },
    close,
  }
  lifetime.addEventListener('abort', close, { once: true })
  return link
}

async function choose(serial: Serial, signal: AbortSignal): Promise<MeshLink> {
  signal.throwIfAborted()
  // requestPort must remain in the user gesture, before the first await.
  const port = await serial.requestPort()
  signal.throwIfAborted()
  await port.open({ baudRate: 115200 })
  try {
    signal.throwIfAborted()
    return selected(port, signal)
  } catch (error) {
    await port.close().catch(() => {})
    throw error
  }
}

// Probing support never enumerates remembered ports or opens the picker.
export function webSerialMesh(): MeshConnector | null {
  if (!globalThis.isSecureContext || typeof navigator === 'undefined') return null
  try {
    const serial = (navigator as Navigator & { serial?: Serial }).serial
    if (!serial || typeof serial.requestPort !== 'function') return null
    return signal => choose(serial, signal)
  } catch {
    return null
  }
}
