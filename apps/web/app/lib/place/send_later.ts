// A menu may stay open after a permission change, or while a thread replaces its
// parent's composer. The same decision drives its explanation and the actual submit.
import type { AccountSession } from '../client/session'
import { activeForward } from '../forward'
import { limitsOf } from '../instance_limits'
import { hasInviteCode, INVITE_POST_TEXT } from '../p2p/flows'
import { charCount } from '../rules'
import { BLOCKED, laterBlocked, type ComposerDraft } from '../scheduled'
import type { RichEmbed } from '../types'
import type {
  Compose,
  ComposeState,
  EmbedsState,
  FilesState,
  GateState,
  LaterState,
  LaterUi,
} from './composer'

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

export function sendLater(d: Destination): Pick<Compose, 'laterDraft'> {
  const { account } = d
  const saving = new Map<string, AbortSignal>()
  let confirmation: object | null = null
  const read = (busy: boolean) => {
    const { key, text, max } = d.state()
    if (key === null) return null
    const { side, stop } = d.later()
    const gate = d.gate()
    const st = account.store.getState()
    const { held: cards, can } = d.embeds()
    const files = d.files()
    const hosted = side === 'hosted'
    const blocked =
      saving.get(key) === account.lifetime.sessionMark()
        ? BLOCKED.saving
        : gate.then?.kind === 'threadsOff'
          ? gate.then.line
          : !gateOpen(gate, account.time.now())
            ? BLOCKED.closed
            : laterBlocked({
                text,
                rich:
                  busy ||
                  activeForward(st.forwardClip) !== null ||
                  files.stuck ||
                  (files.held.length > 0 && !files.add) ||
                  (hosted &&
                    (st.pending[key]?.mode === 'p2p' || (!!st.pending[key] && !files.add))),
                cards: cards.length > 0,
                canEmbed: can,
                files: files.held.length > 0,
                tooLong: charCount(text) > max || d.oversize(text),
                stop,
                cap: hosted ? limitsOf(st.instance).scheduled_per_account : 0,
                waiting: hosted ? (st.scheduled.counts?.waiting ?? 0) : 0,
              })
    return { side, key, text, reply: d.reply(key), blocked, cards, attachments: files.held }
  }
  type Draft = NonNullable<ReturnType<typeof read>>
  // A peer may finish hashing while the calendar is open. Progress and thumbnails
  // are presentation details. File identity, order and what goes with each file aren't.
  const sameFiles = (a: Draft['attachments'], b: Draft['attachments']) =>
    a === b ||
    (a.length === b.length &&
      a.every((f, i) => {
        const other = b[i]
        return (
          f.id === other.id &&
          f.file === other.file &&
          f.spoiler === other.spoiler &&
          f.alt === other.alt &&
          f.mode?.now === other.mode?.now
        )
      }))
  const unchanged = (draft: Draft, expected: Draft) =>
    draft.key === expected.key &&
    draft.text === expected.text &&
    draft.side === expected.side &&
    draft.cards === expected.cards &&
    sameFiles(draft.attachments, expected.attachments) &&
    draft.reply?.id === expected.reply?.id &&
    draft.reply?.mention === expected.reply?.mention

  const submit = async (at: number, expected: Draft, approved = false): Promise<string | null> => {
    const draft = read(false)
    if (!draft || !unchanged(draft, expected)) return BLOCKED.changed
    if (draft.blocked) return draft.blocked
    const session = account.lifetime.sessionMark()
    confirmation = null
    if (!approved && draft.side === 'hosted' && hasInviteCode(draft.text)) {
      // Confirm exactly one snapshot. Use the same admission and in-flight lock
      // again when accepted, including a switch change while the prompt was up.
      const ticket = {}
      confirmation = ticket
      account.store.getState().askConfirm({
        title: 'Post Invite Code',
        body: INVITE_POST_TEXT,
        confirm: 'Schedule',
        action: () => {
          if (session.aborted || confirmation !== ticket) return
          confirmation = null
          const report = (error: string | null) => {
            if (error && !session.aborted) d.report(error)
          }
          void submit(at, draft, true).then(report, () => report(BLOCKED.failed))
        },
      })
      return null
    }
    const current = () =>
      !session.aborted &&
      d.state().key === draft.key &&
      gateOpen(d.gate(), account.time.now()) &&
      d.later().stop === null &&
      (!draft.attachments.length || (d.files().add !== null && !d.files().stuck)) &&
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
    laterDraft(ui: LaterUi) {
      const draft = read(ui.busy)
      if (!draft) return null
      const { key, side, text, reply, blocked } = draft
      const session = account.lifetime.sessionMark()
      const save = async (at: number) => {
        if (session.aborted) return BLOCKED.changed
        return blocked ?? submit(at, draft)
      }
      return {
        side,
        place: key,
        text,
        reply,
        blocked,
        schedule: async at => {
          const error = await save(at)
          if (error && !session.aborted) d.report(error)
        },
        pick: () => {
          const current = !session.aborted && !blocked && read(false)
          if (current && !current.blocked && unchanged(current, draft)) ui.pick(save)
        },
      }
    },
  }
}
