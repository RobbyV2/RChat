// Local pairing only checks an existing configuration. Peer transmissions
// require a separate one-shot approval, verified against a fresh reading.
import type { MeshConnector, MeshLink, MeshNode } from './mesh'
import {
  deadline,
  open,
  select,
  serverFor,
  wait,
  type Bluetooth,
  type Radio,
} from './mesh_bluetooth/gatt'
import { drain, observe } from './mesh_bluetooth/stream'
import { verifyConsent, verifyReading, type Observation } from './mesh_serial/config'
import { approvedPacket, incomingPacket, type PeerTransmission } from './mesh_serial/peer'

const mqtt = new WeakMap<MeshLink, boolean>()
export const meshBluetoothMqtt = (link: MeshLink): boolean | undefined => mqtt.get(link)

async function transmit(
  radio: Radio,
  request: PeerTransmission,
  fresh: Observation,
  signal: AbortSignal
) {
  await wait(signal, async () => {
    // The shared encoder consumes the pending request, checks the owner,
    // transmit mode and consent, and seals only the approved peer text.
    const packet = await approvedPacket(request, fresh, signal)
    try {
      signal.throwIfAborted()
      if (!packet.length || packet.length > 512) throw new Error('Invalid Meshtastic packet size.')
      await radio.to.writeValueWithResponse(packet)
    } finally {
      packet.fill(0)
    }
  })
}

async function choose(bluetooth: Bluetooth, lifetime: AbortSignal): Promise<MeshLink> {
  const device = await select(bluetooth, lifetime)
  lifetime.throwIfAborted()
  const server = serverFor(device)
  const stopped = new AbortController()
  let radio: Radio
  let first: Observation | undefined
  let approved = false
  let busy = false

  function close() {
    if (stopped.signal.aborted) return
    lifetime.removeEventListener('abort', close)
    device.removeEventListener('gattserverdisconnected', close)
    stopped.abort(new Error('The Meshtastic node was disconnected.'))
    mqtt.delete(link)
    first?.clearFingerprint()
    first = undefined
    approved = false
    if (server.connected) server.disconnect()
  }

  async function exclusive<T>(run: () => Promise<T>) {
    stopped.signal.throwIfAborted()
    if (busy) throw new Error('Already reading the node.')
    busy = true
    try {
      return await run()
    } catch (error) {
      close()
      throw error
    } finally {
      busy = false
    }
  }

  function query(signal: AbortSignal, request?: PeerTransmission): Promise<MeshNode> {
    return exclusive(async () => {
      const limit = deadline(stopped.signal, signal)
      let fresh: Observation | undefined
      try {
        fresh = await observe(radio, limit.signal)
        limit.signal.throwIfAborted()
        if (first) verifyReading(first, fresh)
        else first = fresh
        mqtt.set(link, fresh.mqtt)
        if (request) await transmit(radio, request, fresh, limit.signal)
        limit.signal.throwIfAborted()
        return { ...fresh.node }
      } finally {
        if (fresh !== first) fresh?.clearFingerprint()
        limit.done()
      }
    })
  }

  const link: MeshLink = {
    read: signal => query(signal),
    async setup(node, changes, signal) {
      signal.throwIfAborted()
      if (!first) throw new Error('Read the selected node before pairing.')
      verifyConsent(first, node, changes)
      const verified = await query(signal)
      signal.throwIfAborted()
      stopped.signal.throwIfAborted()
      approved = true
      return verified
    },
    peer: {
      async send(request, signal) {
        if (!approved || !first || !request)
          throw new Error('Review the selected node before sending.')
        await query(signal, request)
      },
      async listen(receive, signal) {
        const reviewed = first
        if (!approved || !reviewed) throw new Error('Review the selected node before listening.')
        return exclusive(() =>
          drain(radio, stopped.signal, { release: signal }, bytes => {
            const frame = incomingPacket(bytes, reviewed)
            if (frame) receive(frame)
            return false
          })
        )
      },
    },
    close,
  }
  lifetime.addEventListener('abort', close, { once: true })
  device.addEventListener('gattserverdisconnected', close)
  const limit = deadline(stopped.signal)
  try {
    radio = await open(server, limit.signal)
    limit.signal.throwIfAborted()
    return link
  } catch (error) {
    close()
    throw error
  } finally {
    limit.done()
  }
}

// Support detection must be safe during render. The picker runs synchronously
// inside a fresh user gesture every time the caller asks to select a node.
export function webBluetoothMesh(): MeshConnector | null {
  if (!globalThis.isSecureContext || typeof navigator === 'undefined') return null
  try {
    const bluetooth = (navigator as Navigator & { bluetooth?: Bluetooth }).bluetooth
    if (!navigator.userActivation || typeof bluetooth?.requestDevice !== 'function') return null
    return signal => choose(bluetooth, signal)
  } catch {
    return null
  }
}
