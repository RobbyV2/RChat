import { HostedServer, P2pRoom } from './place'
import { openActionMenu } from '../actions/menu'
import { ask, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { p2pName, personName, type NameValue } from '../names'
import { asAccount } from '../people'
import type { P2pApp } from '../p2p/app/runtime'
import { KEEPER_NOTE, NO_FILES_NOTE, SIZE_NOTE } from '../p2p/hooks'
import { time } from '../platform/time'
import type { AvatarKind } from '../types'
import { OWNER_NOTE, takesOver, webhookUrl, type Webhook } from '../webhooks'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'
import { ops } from '../api/gen'

// The incoming webhooks of a server or a room, as one settings section manages them. A hosted
// server keeps them on its instance. A room names them in its own records, and the instance of
// the member who keeps one holds its URL and the posts that wait for that member's devices.

export interface HookChannel {
  key: string
  name: string
}

export interface HookRow {
  key: string
  name: string
  // The account its name is shown for, where it has one.
  owner: string | null
  channel: string
  avatar: { kind: AvatarKind; color: string | null }
  // What its picture is drawn from when it has no color.
  seed: string
  // Unix seconds; null when never used, undefined where the place can't tell.
  lastUsed: number | null | undefined
  // Who made or keeps it.
  by: NameValue | null
  application?: string
  // A followed channel's line instead of a webhook's.
  follow: string | null
  // Whether its URL is yours to renew.
  mine: boolean
  // Posts waiting for one of your devices.
  pending: number
}

export interface HookForm {
  name: string
  channel: string | null
  kind: AvatarKind
  color: string
}

export interface HookUrl {
  name: string
  url: string
}

export interface HookFacts {
  // Whether you may make and change webhooks here.
  editable: boolean
  channels: HookChannel[]
  lead: string
  // What a place adds about how its webhooks work.
  notes: string[]
  // Changes when the list may have changed.
  rev: number
}

export interface PlaceWebhooks {
  facts: Live<HookFacts>
  // The URL made last, shown once.
  url: Live<HookUrl | null>
  dismissUrl: () => void
  list: () => Promise<HookRow[]>
  create: (form: HookForm) => Promise<void>
  update: (row: HookRow, form: HookForm) => Promise<void>
  // What changing or renewing `row` does to who owns it; null when nothing.
  ownerNote: (row: HookRow) => string | null
  newUrl: (row: HookRow) => Promise<void>
  remove: (row: HookRow) => Promise<void>
  // The URL of `row` while this session still holds it.
  heldUrl: (row: HookRow) => string | null
  // Makes you the one whose devices sign its posts, with a new URL; null where rows have none.
  takeOver: ((row: HookRow) => Promise<void>) | null
  // Posts a test message as the webhook; null where the place has no such thing.
  test: ((row: HookRow) => Promise<void>) | null
  // Opens the row's menu; null where rows have none.
  menu: ((row: HookRow, x: number, y: number) => void) | null
}

// The last URL a place made and who listens for it.
const urlBox = () => {
  let held: HookUrl | null = null
  const urls = new Map<string, string>()
  const heard = new Set<() => void>()
  const tell = () => {
    for (const changed of heard) changed()
  }
  return {
    live: {
      get: () => held,
      subscribe: (changed: () => void) => {
        heard.add(changed)
        return () => void heard.delete(changed)
      },
    } satisfies Live<HookUrl | null>,
    show: (key: string, made: HookUrl) => {
      held = made
      urls.set(key, made.url)
      tell()
    },
    dismiss: () => {
      held = null
      tell()
    },
    forget: (key: string) => void urls.delete(key),
    of: (key: string) => urls.get(key) ?? null,
    heard,
  }
}

const HOSTED_LEAD =
  'A webhook posts into one channel from a script or service through a secret URL. No account needed. Its messages show a WEBHOOK badge.'

const hosted = (account: AccountSession, server: string): PlaceWebhooks => {
  const { store } = account
  const box = urlBox()
  let rev = 0
  const bump = () => {
    rev += 1
    for (const changed of box.heard) changed()
  }
  const facts = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [s.servers[server]?.channels, rev] as const
      },
      ([channels, at]): HookFacts => ({
        editable: true,
        channels: (channels ?? [])
          .filter(c => c.kind === 'text')
          .map(c => ({ key: String(c.id), name: c.name })),
        lead: HOSTED_LEAD,
        notes: [],
        rev: at,
      })
    )
  const known = new Map<string, Webhook>()
  const me = () => store.getState().me?.username
  const row = (h: Webhook): HookRow => ({
    key: String(h.id),
    name: h.name,
    owner: h.creator?.username ?? null,
    channel: String(h.channel_id),
    avatar: { kind: h.avatar_kind, color: h.avatar_color },
    seed: `@webhook:${h.id}`,
    lastUsed: h.last_used_at,
    by: h.creator ? personName(asAccount(h.creator, 'webhook')) : null,
    application: h.application ?? undefined,
    follow:
      h.kind === 'follow'
        ? h.follow
          ? `${h.follow.server} › #${h.follow.channel}`
          : h.name
        : null,
    mine: true,
    pending: 0,
  })
  const patch = (f: HookForm) => ({
    name: f.name.trim(),
    avatar_kind: f.kind,
    avatar_color: f.kind === 'color' ? f.color : null,
  })
  const reveal = (made: { id: number; name: string; path: string }) =>
    box.show(String(made.id), { name: made.name, url: webhookUrl(account.shareOrigin, made.path) })
  return {
    facts: {
      get: facts(false),
      initial: facts(true),
      subscribe: changed => {
        const off = store.subscribe(changed)
        box.heard.add(changed)
        return () => {
          off()
          box.heard.delete(changed)
        }
      },
    },
    url: box.live,
    dismissUrl: box.dismiss,
    list: async () => {
      const list = await sendTo(account, ask.call(ops.list_webhooks, { path: { name: server } }))
      known.clear()
      for (const h of list) known.set(String(h.id), h)
      return list.map(row)
    },
    create: async f => {
      if (f.channel === null) throw new Error('Pick a channel')
      reveal(
        await sendTo(
          account,
          ask.call(ops.create_webhook, {
            path: { name: server },
            body: { channel_id: Number(f.channel), ...patch(f) },
          })
        )
      )
      bump()
    },
    update: async (r, f) => {
      await sendTo(
        account,
        ask.call(ops.update_webhook, {
          path: { name: server, id: Number(r.key) },
          body: {
            ...patch(f),
            channel_id: Number(f.channel ?? r.channel),
          },
        })
      )
      bump()
    },
    ownerNote: r => (takesOver(known.get(r.key)?.creator ?? null, me()) ? OWNER_NOTE : null),
    newUrl: async r => {
      reveal(
        await sendTo(
          account,
          ask.call(ops.reset_token, { path: { name: server, id: Number(r.key) } })
        )
      )
      bump()
    },
    remove: async r => {
      await sendTo(
        account,
        ask.call(ops.delete_webhook, { path: { name: server, id: Number(r.key) } })
      )
      box.forget(r.key)
      bump()
    },
    heldUrl: r => box.of(r.key),
    takeOver: null,
    test: null,
    menu: (row, x, y) =>
      openActionMenu(
        x,
        y,
        { kind: 'webhook', place: HostedServer.open(account, server), row },
        undefined,
        account
      ),
  }
}

// A number that differs when the text does, to tell one list of records from the next.
const mark = (text: string) => {
  let h = 5381
  for (let i = 0; i < text.length; i++) h = ((h << 5) + h + text.charCodeAt(i)) | 0
  return (h >>> 0) * 1024
}

const ROOM_LEAD =
  'A webhook posts into one channel from a script or service through a secret URL on your own instance. Its messages show a WEBHOOK badge.'

export const TEST_POST = 'This is a test message.'

const peer = (app: P2pApp, room: string): PlaceWebhooks => {
  const { useP2p, p2pServer } = app
  const account = app.owner
  const box = urlBox()
  let rev = 0
  const bump = () => {
    rev += 1
    for (const changed of box.heard) changed()
  }
  const view = (initial = false) =>
    (initial ? useP2p.getInitialState() : useP2p.getState()).servers[room]
  const facts = (initial: boolean) =>
    built(
      () => {
        const v = view(initial)
        return [!!v && v.hooksManaged && !v.readOnly, v?.channels, v?.hooks, rev] as const
      },
      ([editable, channels, hooks, at]): HookFacts => ({
        editable,
        channels: (channels ?? [])
          .filter(c => c.kind === 'text' && !c.gone)
          .map(c => ({ key: c.id, name: c.name })),
        lead: ROOM_LEAD,
        notes: [KEEPER_NOTE, NO_FILES_NOTE, SIZE_NOTE],
        rev: at + mark(JSON.stringify(hooks ?? [])),
      })
    )
  const me = () => useP2p.getState().me
  const kept = async () => {
    const mine = me()
    const list = await sendTo(account, ask.call(ops.list_hooks, {}))
    return list.filter(k => k.room === room && k.ik === mine)
  }
  const refused = (text: string | null) => {
    if (text !== null) throw new Error(text)
  }
  // The URL of the webhook `hook` on the account's instance, made again when there is one.
  const makeUrl = async (hook: string, name: string) => {
    const ik = me()
    if (!ik) throw new Error('P2P is not ready')
    const made = await sendTo(account, ask.call(ops.create_hook, { body: { ik, room, hook } }))
    box.show(hook, { name, url: webhookUrl(account.shareOrigin, made.path) })
  }
  const av = (f: HookForm) => (f.kind === 'color' ? f.color : null)
  return {
    facts: {
      get: facts(false),
      initial: facts(true),
      subscribe: changed => {
        const off = useP2p.subscribe(changed)
        box.heard.add(changed)
        return () => {
          off()
          box.heard.delete(changed)
        }
      },
    },
    url: box.live,
    dismissUrl: box.dismiss,
    list: async () => {
      const v = view()
      const mine = me()
      const waiting = v?.hooksManaged ? await kept().catch(() => []) : []
      return (v?.hooks ?? []).map(h => {
        const own = waiting.find(k => k.hook === h.id)
        return {
          key: h.id,
          name: h.name,
          owner: null,
          channel: h.ch,
          avatar: { kind: h.av ? 'color' : 'identicon', color: h.av ?? null },
          seed: `@webhook:${h.id}`,
          lastUsed: own ? own.last_used_at : undefined,
          by: p2pName(app.memberName(room, h.keeper), h.keeper === mine),
          follow: null,
          mine: h.keeper === mine,
          pending: own?.pending ?? 0,
        } satisfies HookRow
      })
    },
    create: async f => {
      if (f.channel === null) throw new Error('Pick a channel')
      const id = await p2pServer.createHook(room, { name: f.name, ch: f.channel, av: av(f) })
      if (id === null) throw new Error("Couldn't make the webhook")
      try {
        await makeUrl(id, f.name.trim())
      } catch (e) {
        await p2pServer.changeHook(room, id, { remove: true })
        throw e
      }
      bump()
    },
    update: async (r, f) => {
      refused(
        await p2pServer.changeHook(room, r.key, {
          name: f.name,
          ch: f.channel ?? r.channel,
          av: av(f),
        })
      )
      bump()
    },
    ownerNote: () => null,
    newUrl: async r => {
      const own = (await kept()).find(k => k.hook === r.key)
      if (!own) await makeUrl(r.key, r.name)
      else {
        const made = await sendTo(account, ask.call(ops.reset_hook_token, { path: { id: own.id } }))
        box.show(r.key, { name: r.name, url: webhookUrl(account.shareOrigin, made.path) })
      }
      bump()
    },
    remove: async r => {
      const own = r.mine ? (await kept().catch(() => [])).find(k => k.hook === r.key) : undefined
      refused(await p2pServer.changeHook(room, r.key, { remove: true }))
      if (own)
        await sendTo(account, ask.call(ops.delete_hook, { path: { id: own.id } })).catch(() => {})
      box.forget(r.key)
      bump()
    },
    heldUrl: r => box.of(r.key),
    takeOver: async r => {
      refused(await p2pServer.changeHook(room, r.key, { takeOver: true }))
      await makeUrl(r.key, r.name)
      bump()
    },
    test: async r => {
      const outcome = await p2pServer.signHookPost(room, r.key, {
        hp: `t${time().now()}`,
        body: TEST_POST,
        emb: [],
      })
      if (outcome !== 'signed') throw new Error("Couldn't post the test message")
    },
    menu: (row, x, y) =>
      openActionMenu(
        x,
        y,
        { kind: 'webhook', place: P2pRoom.open(app, room), row },
        undefined,
        account,
        app
      ),
  }
}

// The incoming webhooks of a server or a room.
export const webhooks = defineFeature<PlaceWebhooks>('webhooks', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
