import type { Cancel, Scheduler } from '../clock'
import { canonicalData, readCanonical } from '../packages/value'
import { anything, arr, jsonObject, obj, str, tagged, type Infer } from '../schema'
import { granted, type PluginGrants } from './grants'
import type { ServicePackage } from './package'

export const SERVICE_BYTES = 1024 * 1024
const HEADER = 8
const MAX_ID = 0xffffffff
const name = str({ min: 1, max: 64 })
const value = anything.refine(v => v !== undefined, 'service data')
const operations = {
  call: obj({ plugin: name, service: name, input: value }),
  invoke: obj({ service: name, input: value }),
  result: obj({ output: value }),
  request: obj({ handler: name, token: name, permissions: arr(str({ max: 260 }), { max: 128 }) }),
  denied: obj({}),
}
const message = tagged('op', operations)

export type Packet = { id: number; body: Infer<typeof message> }

// One transferred buffer, no object graph or transferable capabilities on the wire.
export function encodeService({ id, body }: Packet): ArrayBuffer {
  const data = canonicalData(body)
  if (data.length + HEADER > SERVICE_BYTES || !Number.isSafeInteger(id) || id < 1 || id > MAX_ID)
    throw new RangeError()
  const out = new ArrayBuffer(data.length + HEADER)
  const header = new DataView(out)
  header.setUint32(0, out.byteLength)
  header.setUint32(4, id)
  new Uint8Array(out, HEADER).set(data)
  return out
}

export function decodeService(data: unknown): Packet | null {
  if (!(data instanceof ArrayBuffer) || data.byteLength < HEADER || data.byteLength > SERVICE_BYTES)
    return null
  const header = new DataView(data)
  const id = header.getUint32(4)
  if (!id || header.getUint32(0) !== data.byteLength) return null
  const row = readCanonical(new Uint8Array(data, HEADER), jsonObject, SERVICE_BYTES - HEADER)
  if (!row) return null
  const read = message.parse(row)
  if (!read.ok || Object.keys(row).length !== Object.keys(read.value).length) return null
  return { id, body: read.value }
}

interface Side {
  plugin: ServicePackage
  port: MessagePort
  waiting: Set<number>
  bytes: number
  messages: number
}

interface Pending {
  caller: Side
  callee: Side
  id: number
  cancel: Cancel
}

const bound = new WeakSet<PluginGrants>()

// Hand each worker only the port for its own inspected package. A service receives
// data, never the caller's account handle, gesture token, service port or grants.
export function servicePorts(grants: PluginGrants, clock: Scheduler) {
  if (!granted(grants) || bound.has(grants)) return null
  bound.add(grants)
  const sides = new Map<string, Side>()
  const pending = new Map<number, Pending>()
  let reset: Cancel | null = null
  let serial = 0

  const close = () => {
    reset?.()
    for (const job of pending.values()) job.cancel()
    pending.clear()
    for (const side of sides.values()) {
      side.port.onmessage = null
      side.port.onmessageerror = null
      side.port.close()
      side.waiting.clear()
    }
    sides.clear()
  }
  grants.signal.addEventListener('abort', close, { once: true })

  const send = (side: Side, packet: Packet) => {
    if (grants.signal.aborted) return
    try {
      const bytes = encodeService(packet)
      side.port.postMessage(bytes, [bytes])
    } catch {
      grants.stop()
    }
  }

  const answer = (side: Side, id: number, output?: unknown) => {
    if (!side.waiting.delete(id)) return
    if (output === undefined) send(side, { id, body: { op: 'denied' } })
    else send(side, { id, body: { op: 'result', output } })
  }

  const settle = (callee: Side, sequence: number, output?: unknown) => {
    const item = pending.get(sequence)
    if (!item || item.callee !== callee) return
    pending.delete(sequence)
    item.cancel()
    answer(item.caller, item.id, output)
  }

  const dispatch = (side: Side, event: MessageEvent<unknown>) => {
    if (grants.signal.aborted) return
    const data = event.data
    if (event.ports.length) {
      for (const port of event.ports) port.close()
      return grants.stop()
    }
    if (!(data instanceof ArrayBuffer) || ++side.messages > 200) return grants.stop()
    side.bytes += data.byteLength
    if (side.bytes > 4 * SERVICE_BYTES) return grants.stop()
    reset ??= clock.frame(() => {
      reset = null
      for (const peer of sides.values()) {
        peer.bytes = 0
        peer.messages = 0
      }
    })
    const frame = decodeService(data)
    if (!frame || frame.body.op === 'invoke') return grants.stop()
    const { id, body } = frame
    if (body.op === 'result') return settle(side, id, body.output)
    if (body.op === 'denied') return settle(side, id)
    if (side.waiting.has(id) || side.waiting.size >= 1000) return grants.stop()
    side.waiting.add(id)
    if (body.op === 'request') {
      const { handler, token, permissions } = body
      void grants.request(side.plugin, handler, token, permissions).then(
        ok => answer(side, id, ok),
        () => answer(side, id)
      )
      return
    }
    if (body.op !== 'call') return grants.stop()
    const { plugin, service, input } = body
    const to = sides.get(plugin)
    if (
      !to ||
      !Object.hasOwn(side.plugin.depends, plugin) ||
      !to.plugin.services.includes(service) ||
      pending.size >= 1000
    )
      return answer(side, id)
    if (serial === MAX_ID) return grants.stop()
    const sequence = ++serial
    const cancel = clock.after(5000, () => settle(to, sequence))
    pending.set(sequence, { caller: side, callee: to, id, cancel })
    send(to, { id: sequence, body: { op: 'invoke', service, input } })
  }

  return (plugin: ServicePackage): MessagePort | null => {
    if (!granted(grants) || !grants.plugins.includes(plugin) || sides.has(plugin.id)) return null
    const { port1: port, port2: remote } = new MessageChannel()
    const side: Side = { plugin, port, waiting: new Set(), bytes: 0, messages: 0 }
    sides.set(plugin.id, side)
    port.onmessage = (event: MessageEvent<unknown>) => dispatch(side, event)
    port.onmessageerror = grants.stop
    return remote
  }
}
