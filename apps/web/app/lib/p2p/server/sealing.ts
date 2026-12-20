import { command } from './command'
import { storeRegister } from '../../sealing'
import { followEarlier } from '../seal_earlier'
import type { ServerCtx } from './context'

// Whether this device stores the room's events sealed follows the room's `store` register: from
// the moment a change is admitted here, every event stored after it takes the new form. A device
// that can't keep a device key stores plain.
export async function followStore(cx: ServerCtx, room: string) {
  const store = storeRegister(cx.sumOf(room).store)
  await cx.deps.store.sealing.setRoom(room, store.on).catch(() => {})
  followEarlier(cx.deps.store, room, store, cx.local.search)
}

// Turns "Encrypt stored messages" of a room on or off (`store`). An owner or a member with
// Manage server may. Fields of the register this version doesn't know stay as they are.
export async function setStore(cx: ServerCtx, room: string, on: boolean, earlier = false) {
  return command(cx, room, { op: 'setStore', on, earlier }, s => s.store)
}
