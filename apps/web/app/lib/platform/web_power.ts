import type { Power } from './power'

type Battery = EventTarget & { readonly charging: boolean; readonly level: number }
type Connection = EventTarget & { readonly saveData?: boolean }
interface Source {
  connection?: Connection
  getBattery?(): Promise<Battery>
}

const browser = () => (typeof navigator === 'undefined' ? undefined : (navigator as Source))

// A tab only queries the battery while a consumer is listening. A late answer cannot
// reattach listeners after the last consumer left, including a quick unmount/remount.
export function webPower(source: () => Source | undefined = browser): Power {
  let battery: Battery | undefined
  let connection: Connection | undefined
  let generation = 0
  let previous = false
  const listeners = new Set<() => void>()
  const lowPower = () =>
    connection?.saveData === true ||
    (battery?.charging === false && battery.level >= 0 && battery.level < 0.2)
  const notify = () => {
    const next = lowPower()
    if (previous === next) return
    previous = next
    for (const fn of listeners) fn()
  }
  const listen = async () => {
    const token = ++generation
    try {
      const device = source()
      connection = device?.connection
      connection?.addEventListener('change', notify)
      notify()
      if (!device?.getBattery || token !== generation) return
      const result = await device.getBattery()
      if (token !== generation) return
      battery = result
      battery.addEventListener('levelchange', notify)
      battery.addEventListener('chargingchange', notify)
      notify()
    } catch {
      // Battery Status may be denied by Permissions Policy. Save-Data still applies.
    }
  }
  return {
    lowPower,
    subscribe(fn) {
      const changed = () => fn()
      listeners.add(changed)
      if (listeners.size === 1) void listen()
      return () => {
        if (!listeners.delete(changed) || listeners.size) return
        generation++
        connection?.removeEventListener('change', notify)
        battery?.removeEventListener('levelchange', notify)
        battery?.removeEventListener('chargingchange', notify)
        battery = undefined
        connection = undefined
        previous = false
      }
    },
  }
}
