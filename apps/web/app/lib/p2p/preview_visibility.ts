import { answer, core } from './core_load'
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
  return answer<PreviewChoice | null>(core().latestPreview(JSON.stringify(choices)))
}
