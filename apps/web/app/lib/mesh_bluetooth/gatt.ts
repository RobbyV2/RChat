// Meshtastic client API, Bluetooth LE transport.
// https://meshtastic.org/docs/development/device/client-api/
import { time } from '../platform/time'

const SERVICE = '6ba1b218-15a8-461f-9fa8-5dcae273eafd'
const TO_RADIO = 'f75c76d2-129e-4dad-a1dd-7866124401e7'
const FROM_RADIO = '2c55e69e-4993-11ed-b878-0242ac120002'
const FROM_NUM = 'ed9da18c-a800-4f66-a670-aa7547e34453'

// Minimal Web Bluetooth surface. There is no remembered-device or scan API.
export interface Bluetooth {
  requestDevice(options: { filters: { services: string[] }[] }): Promise<Device>
}

interface Device extends EventTarget {
  readonly gatt?: Server
}

interface Server {
  readonly device: Device
  readonly connected: boolean
  connect(): Promise<Server>
  disconnect(): void
  getPrimaryService(uuid: string): Promise<Service>
}

interface Service {
  readonly uuid: string
  readonly device: Device
  getCharacteristic(uuid: string): Promise<Characteristic>
}

interface Characteristic extends EventTarget {
  readonly uuid: string
  readonly service: Service
  readonly properties: { read: boolean; write: boolean; notify: boolean; indicate: boolean }
  writeValueWithResponse(value: Uint8Array): Promise<void>
  readValue(): Promise<DataView>
  startNotifications(): Promise<Characteristic>
  stopNotifications(): Promise<Characteristic>
}

export interface Radio {
  to: Characteristic
  from: Characteristic
  count: Characteristic
}

// Web Bluetooth promises have no AbortSignal parameter. Cancel the wait
// immediately, including a picker still open in the browser. Never use a
// late selection or start the next GATT operation after cancellation.
export async function wait<T>(signal: AbortSignal, start: () => Promise<T>): Promise<T> {
  signal.throwIfAborted()
  const cancelled = Promise.withResolvers<never>()
  const abort = () => cancelled.reject(signal.reason)
  signal.addEventListener('abort', abort, { once: true })
  try {
    return await Promise.race([start(), cancelled.promise])
  } finally {
    signal.removeEventListener('abort', abort)
  }
}

export function deadline(...signals: AbortSignal[]) {
  const limit = new AbortController()
  const done = time().after(30_000, () =>
    limit.abort(new Error('The Meshtastic node did not answer in time.'))
  )
  return { signal: AbortSignal.any([...signals, limit.signal]), done }
}

const invalid = () => new Error('This device does not provide the Meshtastic Bluetooth service.')
const connecting = new WeakSet<Server>()

export async function select(bluetooth: Bluetooth, signal: AbortSignal) {
  if (!globalThis.isSecureContext || navigator.userActivation?.isActive !== true)
    throw new Error('Choose a Bluetooth node with the connect button.')
  return wait(signal, () => bluetooth.requestDevice({ filters: [{ services: [SERVICE] }] }))
}

export function serverFor(device: Device) {
  const server = device.gatt
  if (!server || server.device !== device) throw invalid()
  if (server.connected || connecting.has(server)) throw new Error('The Bluetooth node is in use.')
  return server
}

export async function open(server: Server, signal: AbortSignal): Promise<Radio> {
  // A cancelled connect can still complete. Keep it distinct from a
  // subsequent selection of the same node until it actually settles.
  await wait(signal, async () => {
    connecting.add(server)
    try {
      const connected = await server.connect()
      if (signal.aborted && server.connected) server.disconnect()
      if (connected !== server || !server.connected) throw invalid()
    } finally {
      connecting.delete(server)
    }
  })
  const service = await wait(signal, () => server.getPrimaryService(SERVICE))
  if (service.uuid !== SERVICE || service.device !== server.device) throw invalid()

  async function get(uuid: string) {
    const value = await wait(signal, () => service.getCharacteristic(uuid))
    if (value.uuid !== uuid || value.service !== service) throw invalid()
    return value
  }
  // Serialize GATT operations. Verify all three before the first query.
  const to = await get(TO_RADIO)
  const from = await get(FROM_RADIO)
  const count = await get(FROM_NUM)
  if (
    !to.properties.write ||
    typeof to.writeValueWithResponse !== 'function' ||
    !from.properties.read ||
    typeof from.readValue !== 'function' ||
    !(count.properties.notify || count.properties.indicate) ||
    typeof count.startNotifications !== 'function' ||
    typeof count.stopNotifications !== 'function'
  )
    throw invalid()
  return { to, from, count }
}
