import { arr, bool, choice, lit, obj, parseJson, str, type Infer } from '../schema'
import { readLocal, writeLocal, type SettingPlace } from '../settings'
import { FORUM_LIMIT, POST_TYPES, type ForumOptions } from './rules'

const saved = obj({
  v: lit(1),
  title: str({ max: 2 * FORUM_LIMIT.title }),
  body: str({ max: 8000 }),
  tags: arr(str({ min: 1, max: 64 }), { max: FORUM_LIMIT.attached }),
  ptype: choice(...POST_TYPES),
  replies: bool,
  choices: str({ max: 4040 }),
})
export type Draft = Infer<typeof saved>

export const blankDraft = (options: ForumOptions): Draft => ({
  v: 1,
  title: '',
  body: options.templates[options.default_type] ?? '',
  ptype: options.default_type,
  tags: [],
  replies: true,
  choices: '',
})

export function changeType(before: Draft, ptype: Draft['ptype'], options: ForumOptions): Draft {
  const untouched = !before.body || before.body === options.templates[before.ptype]
  return { ...before, ptype, body: untouched ? (options.templates[ptype] ?? '') : before.body }
}

export type DraftOwner = { account: string; device: string } & (
  { kind: 'peer'; identity: string; room: string } | { kind: 'hosted'; server: string }
)

export function draftKey(home: SettingPlace & { origin: string }, owner: DraftOwner, ch: string) {
  return home.scoped(
    'rchat_forum_draft:' +
      JSON.stringify([
        home.origin,
        owner.account,
        owner.device,
        owner.kind,
        ...(owner.kind === 'peer' ? [owner.identity, owner.room] : [owner.server]),
        ch,
      ])
  )
}

export function readDraft(raw: string | null) {
  if (!raw || raw.length > 65536) return null
  const result = parseJson(raw, saved)
  return result.ok ? result.value : null
}

const moved = 'This draft changed elsewhere. Reopen it before saving again.'

// A late send may clear only the copy the author opened or saved in this editor.
export function openDraft(key: string, current: () => boolean) {
  let before = current() ? readLocal(key) : null
  const initial = readDraft(before)
  const broken = before !== null && !initial
  const change = (draft: Draft | null) => {
    if (!current()) return 'This forum is no longer open.'
    if (readLocal(key) !== before) return moved
    if (before === null && !draft) return null
    if (draft && (broken || !saved.parse(draft).ok)) return 'Cannot save this draft on this device.'
    const raw = draft ? JSON.stringify(draft) : null
    if (!writeLocal(key, raw) || readLocal(key) !== raw) return 'Could not update the saved draft.'
    before = raw
    return null
  }
  return { initial, broken, change }
}
