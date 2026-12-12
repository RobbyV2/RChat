// A menu may stay open after a permission change, or while a thread replaces its
// parent's composer. The same decision drives its explanation and the actual submit.
import type { AccountSession } from '../client/session'
import { activeForward } from '../forward'
import { limitsOf } from '../instance_limits'
import { charCount } from '../rules'
import { BLOCKED, laterBlocked, type ComposerDraft } from '../scheduled'
import type { RichEmbed } from '../types'
import type { Compose, ComposeState, EmbedsState, FilesState, GateState, LaterState, LaterUi } from './composer'

interface Submission {
  key: string
  text: string
  at: number
  cards: readonly RichEmbed[]
  reply: ComposerDraft['reply']
  current(): boolean
}

interface Destination {
  account: AccountSession
  state(): ComposeState
  gate(): GateState
  later(): LaterState
  files(): FilesState
  embeds(): EmbedsState
  reply(key: string): ComposerDraft['reply']
  oversize(text: string): boolean
  write(submission: Submission): Promise<string | null>
  report(error: string): void
}

export const gateOpen = ({ first, then, until }: GateState, now: number) =>
  !first && !then && (until === null || until <= now)

export function sendLater(d: Destination): Pick<Compose, 'scheduleAt' | 'laterDraft'> {
  const { account } = d
  const saving = new Map<string, AbortSignal>()
  const read = (busy: boolean) => {
    const { key, text, max } = d.state()
    if (key === null) return null
    const { side, enabled } = d.later()
    const gate = d.gate()
    const st = account.store.getState()
    const { held: cards, can } = d.embeds()
    const files = d.files()
    const hosted = side === 'hosted'
    const blocked = saving.get(key) === account.lifetime.sessionMark() ? BLOCKED.saving
      : gate.then?.kind === 'threadsOff' ? gate.then.line
      : !gateOpen(gate, account.time.now()) ? BLOCKED.closed
      : laterBlocked({
          text,
          rich: busy || activeForward(st.forwardClip) !== null || files.stuck ||
            (hosted && (st.pending[key]?.mode === 'p2p' || (!!st.pending[key] && !files.add))),
          cards: cards.length > 0,
          canEmbed: can,
          files: files.held.length > 0,
          tooLong: charCount(text) > max || d.oversize(text),
          on: enabled,
          cap: hosted ? limitsOf(st.instance).scheduled_per_account : 0,
          waiting: hosted ? st.scheduled.counts?.waiting ?? 0 : 0,
        })
    return { side, key, text, reply: d.reply(key), blocked, cards }
  }
  const submit = async (at: number, expected?: string) => {
    const draft = read(false)
    if (!draft || (expected !== undefined && expected !== draft.key)) return BLOCKED.changed
    if (draft.blocked) return draft.blocked
    const session = account.lifetime.sessionMark()
    const current = () => !session.aborted && d.state().key === draft.key &&
      gateOpen(d.gate(), account.time.now()) && d.later().enabled &&
      (!draft.cards.length || d.embeds().can)
    saving.set(draft.key, session)
    try {
      return await d.write({ ...draft, at, current })
    } catch {
      return BLOCKED.failed
    } finally {
      if (saving.get(draft.key) === session) saving.delete(draft.key)
    }
  }
  return {
    scheduleAt: at => submit(at),
    laterDraft(ui: LaterUi) {
      const draft = read(ui.busy)
      if (!draft) return null
      const { key, side, text, reply, blocked } = draft
      const session = account.lifetime.sessionMark()
      return {
        side, place: key, text, reply, blocked,
        schedule: async at => {
          if (session.aborted || blocked) return
          const error = await submit(at, key)
          if (error && !session.aborted) d.report(error)
        },
        pick: () => {
          if (!session.aborted && !blocked && d.state().key === key) ui.pick()
        },
      }
    },
  }
}
