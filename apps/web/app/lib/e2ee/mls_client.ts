// The page's handle on the device's MLS engine. Every method runs in the worker of the tab that
// owns the device (owner_tab.ts); the page never loads the encryption module.
import { rulesBase } from '../perms_load'
import type { DeviceInfo } from './engine'
import { ownerFor, webOwnerEnv, type Owner, type OwnerEnv, type PortLike } from './owner_tab'

export type { DeviceInfo } from './engine'

export interface Mls {
  device(): Promise<DeviceInfo | null>
  newDevice(username: string, shared: boolean, share?: string): Promise<DeviceInfo>
  // Opens a shared computer's device with its session's share (base64url).
  unlock(share: string): Promise<boolean>
  // Signs with the device signature key; callers pass the labelled input.
  sign(input: Uint8Array): Promise<Uint8Array>
  keyPackages(n: number, lastResort: boolean, now: number, days: number): Promise<string[]>
  // Wipes the keys, then the storage.
  forget(): Promise<void>
  isOwner(): boolean
  close(): void
}

// The worker that runs the engine: the app's one worker script, which serves `{e2ee}` requests.
export const mlsWorker = (): PortLike => {
  const w = new Worker(new URL('../p2p/p2p.worker.ts', import.meta.url), { type: 'module' })
  return {
    postMessage: m => w.postMessage(m),
    get onmessage() {
      return w.onmessage as PortLike['onmessage']
    },
    set onmessage(fn) {
      w.onmessage = fn as typeof w.onmessage
    },
    close: () => w.terminate(),
  }
}

const handle = (owner: Owner): Mls => ({
  device: () => owner.call('device', []),
  newDevice: (username, shared, share) => owner.call('newDevice', [username, shared, share]),
  unlock: share => owner.call('unlock', [share]),
  sign: input => owner.call('sign', [input]),
  keyPackages: (n, lastResort, now, days) => owner.call('keyPackages', [n, lastResort, now, days]),
  forget: () => owner.call('forget', []),
  isOwner: () => owner.isOwner(),
  close: () => owner.close(),
})

// The engine of the account `scope` (its instance and username) on this browser profile. Its
// worker opens the storage first, wiping a shared computer's keys when `session` is false.
export const mls = async (
  scope: string,
  session: boolean,
  env: (init: OwnerEnv['init']) => OwnerEnv = init => webOwnerEnv(mlsWorker, init)
): Promise<Mls> =>
  handle(await ownerFor(scope, env({ method: 'start', args: [scope, session, rulesBase()] })))
