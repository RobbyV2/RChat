import { isRecord } from '../bytes'
import { isEventId, previewHidden } from './content'

export interface PreviewChoice {
  id: string
  ts: number
  hidden: boolean
  after?: string
}

export const previewChoice = (id: string, ts: number, content: unknown): PreviewChoice | null => {
  const hidden = previewHidden(content)
  if (hidden === undefined) return null
  const after =
    isRecord(content) && isEventId(content.noemb_after) ? content.noemb_after : undefined
  return { id, ts, hidden, after }
}

// A change names the choice its author saw. A longer chain wins even when the author's clock
// is behind a moderator's. Concurrent changes at the same depth use the signed time and id.
// Only admitted changes about this message enter the chain. Signed hashes cannot form a cycle.
export function latestPreview(choices: PreviewChoice[]): PreviewChoice | null {
  if (choices.length < 2) return choices[0] ?? null
  const known = new Set(choices.map(c => c.id))
  const children = new Map<string, PreviewChoice[]>()
  let level: PreviewChoice[] = []
  for (const choice of choices) {
    if (!choice.after || !known.has(choice.after)) level.push(choice)
    else {
      const siblings = children.get(choice.after)
      if (siblings) siblings.push(choice)
      else children.set(choice.after, [choice])
    }
  }
  let best: PreviewChoice | null = null
  while (level.length) {
    best = level.reduce((a, b) => (b.ts > a.ts || (b.ts === a.ts && b.id > a.id) ? b : a))
    level = level.flatMap(c => children.get(c.id) ?? [])
  }
  return best
}
