import type { FeedbackSpan } from '../api/gen'
import { choice, int, lit, obj, str, type Infer } from '../schema'

const key = str({ min: 1, max: 512 })
const label = str({ max: 400 })
const id = int({ min: 1 })
const ref = obj({
  server: key.optional(),
  channel: id.optional(),
  message: id.optional(),
  dm: id.optional(),
  p2p: key.optional(),
})

const actor = obj({ account: key, identity: key.optional() })
const target = obj({ kind: key, label, ref: ref.optional() })
const argument = obj({ name: label, value: label })
const via = choice('palette', 'menu', 'key', 'bar', 'button', 'server', 'notice', 'api')
const outcome = choice('ok', 'error', 'cancelled', 'info')
const undo = choice('available', 'used', 'expired')

// Decode the same shape at the storage and export boundaries. No unknown fields survive.
export const logEntry = obj({
  v: lit(1),
  id: str({ min: 1, max: 64 }).refine(s => /^[\w-]+$/.test(s), 'a record id'),
  at: int({ min: 0, max: 8_640_000_000_000_000 }),
  actor,
  via,
  action: key,
  title: label,
  target: target.optional(),
  args: argument.array({ max: 32 }).optional(),
  outcome,
  text: label.optional(),
  ms: int({ min: 0 }).optional(),
  undo: undo.optional(),
})

export type LogEntry = Infer<typeof logEntry>
export type LogActor = Infer<typeof actor>
export type LogTarget = Infer<typeof target>
export type LogRef = Infer<typeof ref>
export type LogArg = Infer<typeof argument>
export type LogVia = Infer<typeof via>
export type LogOutcome = Infer<typeof outcome>
export type LogUndo = Infer<typeof undo>
export type LogSpan = FeedbackSpan

export type { Feedback as LogResult } from '../actions/types'

export interface LogPrefs {
  v: 1
  on: boolean
  days: number
  max: number
  keep_after_sign_out: boolean
}
