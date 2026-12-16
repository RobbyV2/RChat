// The shapes of the encryption key backup: the header sealed to the backup phrase's key, and how
// a group's epochs split into items. The encryption module makes the keys and seals the items.
import { arr, int, obj, orNull, str, type Infer } from '../schema'

// Most epochs one item holds.
export const RUN_MAX = 256
export type ItemKind = 'epochs' | 'trust'
export const TRUST_ITEM = 'trust'

const ITEMS_KEY = obj({ version: int(), key: str() })

// The header as it opens: the account's identity key and every items key, newest first.
export const HEADER = obj({
  v: int(),
  identity_sk: str(),
  identity_seq: int(),
  items_keys: arr(ITEMS_KEY, { max: 10_000 }),
})
export type Header = Infer<typeof HEADER>

const EPOCH = obj({ s: str(), start: int(), end: orNull(int()) })

// An `epochs` item: the content secrets of epochs `from..=to` of a group, with their times.
export const EPOCHS = obj({
  v: int(),
  group: str(),
  from: int(),
  to: int(),
  epochs: arr(EPOCH, { max: RUN_MAX }),
})
export type EpochsItem = Infer<typeof EPOCHS>

export interface KeptEpoch {
  epoch: number
  content: string
  start: number
  end: number | null
}

export const itemName = (gid: string, from: number) => `${gid}:${from}`

// A group's epochs as items: contiguous runs, each within one block of `RUN_MAX` epochs, so the
// same epochs always make the same items and a new item starts at a gap.
export const runsOf = (gid: string, kept: readonly KeptEpoch[]): EpochsItem[] => {
  const sorted = [...kept].sort((a, b) => a.epoch - b.epoch)
  const out: EpochsItem[] = []
  for (const e of sorted) {
    const last = out.at(-1)
    const joins =
      last &&
      last.to + 1 === e.epoch &&
      Math.floor(last.from / RUN_MAX) === Math.floor(e.epoch / RUN_MAX)
    const entry = { s: e.content, start: e.start, end: e.end }
    if (joins) {
      last.to = e.epoch
      last.epochs.push(entry)
    } else if (!last || last.to !== e.epoch) {
      out.push({ v: 1, group: gid, from: e.epoch, to: e.epoch, epochs: [entry] })
    }
  }
  return out
}
