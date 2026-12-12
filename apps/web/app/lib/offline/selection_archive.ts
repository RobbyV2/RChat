import { client } from '../client/client'
import type { AccountSession } from '../client/session'
import { hereAt, type HereAt } from '../place/here'
import { sharing } from '../platform'
import { saveStream, startFile } from '../platform/save_stream'
import { isSelected, type Selection } from '../selection'
import { samePicks, selectedPages } from '../selection_pages'
import { sealedPollOf, sealedTextOf, sealedTimerOf } from '../slices/e2ee'
import type { RChatState } from '../store_types'
import type { Message } from '../types'
import { readableArchive, type MessageChoice, type ReadableOrigin } from './readable'

function location(account: AccountSession, at: HereAt): ReadableOrigin | null {
  const { instance, me, guest, streamer, staffOpen, e2ee } = account.store.getState()
  if (!instance || !me || guest || streamer || !at.list || e2ee.device?.shared) return null
  const base = {
    origin: account.conn.origin,
    host: instance.host,
    instance: instance.id,
    username: me.username,
  }
  const t = at.target
  if (t.kind === 'peer') {
    const identity = at.identity?.useP2p.getState().ik
    if (!identity) return null
    return {
      ...base,
      conversation: { kind: 'peer', identity, room: t.room, channel: t.ch, thread: at.list.root },
    }
  }
  const v = t.kind === 'thread' ? t.place : t
  const thread = t.kind === 'thread' ? t.root : null
  if (v.kind === 'channel' && staffOpen.includes(v.channelId)) return null
  if (v.kind === 'channel')
    return {
      ...base,
      conversation: { kind: 'channel', server: v.server, channel: v.channelId, thread },
    }
  return v.kind === 'dm' ? { ...base, conversation: { kind: 'dm', dm: v.dmId, thread } } : null
}

function belongs(m: Message, origin: ReadableOrigin) {
  const c = origin.conversation
  if (c.kind === 'peer') return m.channel_id === null && m.dm_id === null
  if (m.thread_root_id !== c.thread) return false
  return c.kind === 'dm'
    ? m.dm_id === c.dm && m.channel_id === null
    : m.channel_id === c.channel && m.dm_id === null
}

function opened(state: RChatState, m: Message): MessageChoice['opened'] {
  if (!m.e2ee || state.e2ee.device?.state !== 'active' || m.e2ee.timer !== 0) return
  const shown = state.e2ee.shown[m.id]
  if (shown?.kind !== 'ok' || shown.mismatch || shown.fwd || sealedTimerOf(state, m)) return
  const text = sealedTextOf(state, m)
  if (text !== null) return { text, poll: sealedPollOf(state, m)?.poll }
}

interface Options {
  encrypted: boolean
  history: boolean
  signal: AbortSignal
  progress(written: number, skipped: number): void
}

const active = new WeakSet<AccountSession>()

export function archiveSelection(account: AccountSession, selection: Selection) {
  const at = hereAt(account, null)
  if (
    !at?.list ||
    at.list.scope !== selection.scope ||
    !samePicks(selection, account.store.getState().selection)
  )
    return null
  const origin = location(account, at)
  if (!origin) return null
  const c = origin.conversation
  const peer = c.kind === 'peer'
  const history = !peer && (selection.all || !!selection.authors.size)
  const title =
    c.kind === 'channel'
      ? '#' + c.channel + ' · ' + c.server
      : c.kind === 'dm'
        ? 'Direct messages'
        : c.channel
          ? 'P2P channel'
          : 'P2P conversation'
  const session = account.lifetime.sessionMark()
  const shown = client.shownVersion()
  const still = () => {
    const state = account.store.getState()
    if (
      session.aborted ||
      client.shownVersion() !== shown ||
      client.shown() !== account ||
      state.selectionBusy ||
      !samePicks(selection, state.selection)
    )
      return null
    const here = hereAt(account, null, at.kind)
    if (!here?.list || here.list.scope !== selection.scope || here.identity !== at.identity)
      return null
    if (JSON.stringify(location(account, here)) !== JSON.stringify(origin)) return null
    return here.list
  }
  const pick = (id: string, m: Message) =>
    isSelected(selection, {
      id: peer ? id : m.id,
      author: m.author,
    })
  const loaded = at.list.messages.filter(
    ({ id, message }) => id !== at.list?.root && pick(id, message) && belongs(message, origin)
  )
  return {
    origin,
    history,
    loaded: loaded.length,
    async save(opts: Options) {
      if (active.has(account)) throw new Error('An export is already running.')
      if (peer && !opts.encrypted) throw new Error('Choose whether to include encrypted messages.')
      active.add(account)
      const stopped = new AbortController()
      const signal = AbortSignal.any([session, opts.signal, stopped.signal])
      const guard = () => {
        const current = still()
        if (!current) stopped.abort(new Error('The selection changed. Open the export again.'))
        signal.throwIfAborted()
        return current!
      }
      const watch = () => {
        if (!signal.aborted && !still()) stopped.abort(new Error('The selection changed.'))
      }
      const off = [
        account.store.subscribe(watch),
        client.subscribe(watch),
        at.identity?.useP2p.subscribe(watch),
      ]
      const messages = async function* (): AsyncGenerator<MessageChoice> {
        if (history && opts.history) {
          for await (const rows of selectedPages(account, selection, () => !!still(), signal)) {
            const list = guard()
            const state = account.store.getState()
            const held = new Map(list.messages.map(r => [r.message.id, r.message]))
            for (const m of rows) {
              if (!belongs(m, origin)) throw new Error('A message belongs to another conversation.')
              if (Object.hasOwn(state.blocked, m.author.username)) continue
              const local = held.get(m.id)
              const same =
                local?.e2ee &&
                m.e2ee &&
                local.e2ee.env === m.e2ee.env &&
                local.author.username === m.author.username &&
                local.e2ee.group === m.e2ee.group
              yield {
                id: m.id,
                message: m,
                opened: opts.encrypted && same ? opened(state, local!) : undefined,
              }
            }
          }
        } else {
          const held = new Map(guard().messages.map(row => [row.id, row.message]))
          for (const row of loaded) {
            const m = held.get(row.id)
            if (!m || !pick(row.id, m) || !belongs(m, origin)) continue
            yield {
              id: peer ? row.id : m.id,
              message: m,
              opened: !peer && opts.encrypted ? opened(account.store.getState(), m) : undefined,
            }
          }
        }
      }
      try {
        guard()
        const now = account.time.now()
        const name = 'rchat-export-' + new Date(now).toISOString().slice(0, 10) + '.zip'
        const out = await startFile(sharing(account), name, 'application/zip')
        if (!out) return null
        return await saveStream(out, signal, async write => {
          guard()
          const result = await readableArchive(write, {
            now,
            origin,
            title,
            encrypted: opts.encrypted,
            rows: messages(),
            progress: opts.progress,
          })
          guard()
          return result
        })
      } finally {
        for (const remove of off) remove?.()
        active.delete(account)
      }
    },
  }
}
