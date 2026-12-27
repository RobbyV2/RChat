// Only opaque key IDs, counters, hashes and airtime clocks. No room names,
// sender keys, text or radio payloads enter this account's local ledger.
import type { E2eeDb } from '../e2ee/storage'
import { arr, int, obj, str } from '../schema'

const uint = int({ min: 0, max: 0xffffffff })
const nextCounter = int({ min: 0, max: 0x100000000 })
const receipt = obj({ key: str(), minute: uint, counter: uint, hash: str() })
const history = arr(receipt, { max: 10_000 })

export interface Reservation {
  key: string
  node: string
  device: string
  space: string
  now: number
  rate: number
  slow: number
}

const corrupt = () => new Error('Mesh storage is unavailable. Reconnect before sending.')

export async function reserve(db: E2eeDb, request: Reservation) {
  const { key, node, device, space, now, rate, slow } = request
  if (
    !uint.parse(now).ok ||
    !Number.isInteger(rate) ||
    rate < 10 ||
    rate > 3600 ||
    !Number.isSafeInteger(slow) ||
    slow < 0
  )
    throw corrupt()
  const tx = db.transaction('meta', 'readwrite', { durability: 'strict' })
  const names = [
    'mesh-next:' + key,
    'mesh-radio:' + node,
    'mesh-device:' + device,
    'mesh-slow:' + space,
  ]
  const [next, radio, last, channel] = await Promise.all(names.map(name => tx.store.get(name)))
  const n = nextCounter.parse(next ?? 0)
  if (
    !n.ok ||
    next === null ||
    ![radio, last, channel].every(x => x === undefined || uint.parse(x).ok)
  )
    throw corrupt()
  const previous = Math.max(radio ?? 0, last ?? 0)
  const wait = Math.max(previous + rate, (channel ?? 0) + slow) - now
  if (wait > 0) throw new Error('Next mesh message in ' + wait + ' s')
  const counter =
    next === undefined ? crypto.getRandomValues(new Uint32Array(1))[0] & 0x7fffffff : n.value
  if (counter > 0xffffffff) throw new Error('Exchange new mesh keys before sending.')
  await Promise.all([...names.map((name, i) => tx.store.put(i ? now : counter + 1, name)), tx.done])
  return { counter, previous }
}

// Deduplicate authenticated bytes. Two distinct frames with the same
// counter stay unconfirmed, since another key holder could forge the first.
export async function remember(
  db: E2eeDb,
  item: { key: string; minute: number; counter: number; hash: string },
  today: number
) {
  const tx = db.transaction('meta', 'readwrite', { durability: 'strict' })
  const name = 'mesh-peer-receipts'
  const stored = await tx.store.get(name)
  const parsed = history.parse(stored === undefined ? [] : stored)
  if (!parsed.ok) throw corrupt()
  const kept = parsed.value.filter(row => row.minute >= (today - 1) * 1440)
  let same = 0
  let before = 0
  let after = 0
  for (const row of kept) {
    if (row.hash === item.hash) return false
    if (row.key !== item.key) continue
    if (row.counter === item.counter) same++
    if (Math.abs(row.minute - item.minute) <= 1) {
      if (row.minute <= item.minute) before++
      if (row.minute >= item.minute) after++
    }
  }
  if (same >= 2 || Math.max(before, after) >= 13 || kept.length >= 10_000) return false
  await Promise.all([tx.store.put([...kept, item], name), tx.done])
  return true
}
