import { HostedServer, P2pRoom } from './place'
import { openActionMenu } from '../actions/menu'
import { ask, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { p2pName, personName, type NameValue } from '../names'
import { asAccount } from '../people'
import type { P2pApp } from '../p2p/app/runtime'
import { OUT_EVENTS, OUT_HOOKS_PER_ROOM, OUT_KEEPER_NOTE, OUT_ROOM_NOTE } from '../p2p/out_hooks'
import type { UserRef } from '../types'
import { OUTGOING_EVENTS, OUTGOING_MAX, outgoingUrl, takesOver, type Delivery } from '../webhooks'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'
import { ops } from '../api/gen'

// The outgoing webhooks of a server or a room, as one settings section manages them. A hosted
// server keeps them on its instance. A room names them in its own records, and the instance of
// the member who keeps one holds its URL and secret and sends what that member's devices hand it.

export interface OutRow {
  key: string
  name: string
  // Empty where you can't see any of it.
  url: string
  urlHidden: boolean
  events: string[]
  // The account behind it on this instance, where it has one.
  creator: UserRef | null
  // Who keeps it, where the place names people its own way.
  by: NameValue | null
  enabled: boolean
  disabledAt: number | null
  disabledReason: string | null
  // Whether its switch, secret, test and deliveries are yours to use.
  mine: boolean
  // Whether changing what it sends, turning it on or renewing its secret makes it yours.
  takesOver: boolean
}

export interface OutForm {
  name: string
  url: string
  events: string[]
}

export interface OutSecret {
  name: string
  value: string
}

export interface OutFacts {
  editable: boolean
  // The most a place can have.
  max: number
  lead: string
  notes: string[]
  // What taking one over means here.
  takeNote: string
  // Changes when the list may have changed.
  rev: number
}

export interface OutList {
  // Whether the instance sends outgoing webhooks at all.
  available: boolean
  rows: OutRow[]
}

export interface PlaceOutgoing {
  events: typeof OUTGOING_EVENTS
  facts: Live<OutFacts>
  list: () => Promise<OutList>
  create: (form: OutForm) => Promise<OutSecret>
  update: (row: OutRow, form: OutForm) => Promise<void>
  // Turns it on or off; `url` when turning it on makes it yours.
  enable: (row: OutRow, on: boolean, url?: string) => Promise<void>
  newSecret: (row: OutRow, url?: string) => Promise<OutSecret>
  remove: (row: OutRow) => Promise<void>
  test: (row: OutRow) => Promise<void>
  // The recent deliveries of the webhook with this key, where they are yours to read.
  deliveries: (key: string) => Promise<Delivery[]>
  // Opens the row's menu; null where rows have none.
  menu: ((row: OutRow, x: number, y: number) => void) | null
}

const HOSTED_LEAD =
  'Outgoing webhooks send events from this server to a URL you choose, as signed JSON.'
const HOSTED_TAKE =
  'You will become the owner of this webhook. It will then send only what you can see.'

const hosted = (account: AccountSession, server: string): PlaceOutgoing => {
  const { store } = account
  const facts: OutFacts = {
    editable: true,
    max: OUTGOING_MAX,
    lead: HOSTED_LEAD,
    notes: [],
    takeNote: HOSTED_TAKE,
    rev: 0,
  }
  const id = (row: OutRow) => Number(row.key)
  return {
    events: OUTGOING_EVENTS,
    facts: { get: () => facts, subscribe: () => () => {} },
    list: async () => {
      const me = store.getState().me?.username
      const data = await sendTo(account, ask.call(ops.list_outgoing, { path: { name: server } }))
      return {
        available: data.available,
        rows: data.webhooks.map(h => ({
          key: String(h.id),
          name: h.name,
          url: h.url,
          urlHidden: h.url_hidden === true,
          events: h.events,
          creator: h.creator ?? null,
          by: h.creator ? personName(asAccount(h.creator, 'webhook')) : null,
          enabled: h.enabled,
          disabledAt: h.disabled_at ?? null,
          disabledReason: h.disabled_reason ?? null,
          mine: true,
          takesOver: takesOver(h.creator ?? null, me),
        })),
      }
    },
    create: async f => {
      const made = await sendTo(
        account,
        ask.call(ops.create_outgoing, {
          path: { name: server },
          body: { name: f.name.trim(), url: f.url.trim(), events: f.events },
        })
      )
      return { name: made.name, value: made.secret }
    },
    update: async (row, f) => {
      await sendTo(
        account,
        ask.call(ops.update_outgoing, {
          path: { name: server, id: id(row) },
          body: {
            name: f.name.trim(),
            url: outgoingUrl(
              { url: row.url, events: row.events, url_hidden: row.urlHidden },
              f.url
            ),
            events: f.events,
          },
        })
      )
    },
    enable: async (row, on, url) => {
      await sendTo(
        account,
        ask.call(ops.update_outgoing, {
          path: { name: server, id: id(row) },
          body: url === undefined ? { enabled: on } : { enabled: on, url },
        })
      )
    },
    newSecret: async (row, url) => {
      const made = await sendTo(
        account,
        ask.call(ops.reset_secret, {
          path: { name: server, id: id(row) },
          body: url === undefined ? undefined : { url },
        })
      )
      return { name: made.name, value: made.secret }
    },
    remove: async row => {
      await sendTo(account, ask.call(ops.delete_outgoing, { path: { name: server, id: id(row) } }))
    },
    test: async row => {
      await sendTo(account, ask.call(ops.test_outgoing, { path: { name: server, id: id(row) } }))
    },
    deliveries: key =>
      sendTo(account, ask.call(ops.list_deliveries, { path: { name: server, id: Number(key) } })),
    menu: (row, x, y) =>
      openActionMenu(
        x,
        y,
        { kind: 'out_webhook', place: HostedServer.open(account, server), row },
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
  'Outgoing webhooks send events from this server to a URL you choose, as signed JSON, through your own instance.'
const ROOM_TAKE =
  'Your devices hand over its events from now on, and your instance sends them with a new secret.'

const peer = (app: P2pApp, room: string): PlaceOutgoing => {
  const { useP2p, p2pServer } = app
  const account = app.owner
  let rev = 0
  const heard = new Set<() => void>()
  const bump = () => {
    rev += 1
    for (const changed of heard) changed()
    app.p2pHost.outHooksChanged()
  }
  const view = (initial = false) =>
    (initial ? useP2p.getInitialState() : useP2p.getState()).servers[room]
  const facts = (initial: boolean) =>
    built(
      () => {
        const v = view(initial)
        return [!!v && v.hooksManaged && !v.readOnly, v?.outHooks, rev] as const
      },
      ([editable, hooks, at]): OutFacts => ({
        editable,
        max: OUT_HOOKS_PER_ROOM,
        lead: ROOM_LEAD,
        notes: [OUT_KEEPER_NOTE, OUT_ROOM_NOTE],
        takeNote: ROOM_TAKE,
        rev: at + mark(JSON.stringify(hooks ?? [])),
      })
    )
  const me = () => useP2p.getState().me
  const refused = (text: string | null) => {
    if (text !== null) throw new Error(text)
  }
  const kept = async () => {
    const mine = me()
    const listed = await sendTo(account, ask.call(ops.list_out_hooks, {}))
    return {
      available: listed.available,
      hooks: listed.webhooks.filter(k => k.room === room && k.ik === mine),
    }
  }
  const own = async (row: OutRow) => {
    const found = row.mine ? (await kept()).hooks.find(k => k.hook === row.key) : undefined
    if (!found) throw new Error('This webhook is not on your instance. Take it over first')
    return found
  }
  // Makes the webhook on the account's instance, or gives the one it keeps a new destination.
  const keep = async (hook: string, name: string, url: string, events: string[]) => {
    const ik = me()
    if (!ik) throw new Error('P2P is not ready')
    const made = await sendTo(
      account,
      ask.call(ops.create_out_hook, { body: { ik, room, hook, url, events } })
    )
    return { name, value: made.secret }
  }
  const takeOver = async (row: OutRow, url: string) => {
    if (!row.mine) refused(await p2pServer.changeOutHook(room, row.key, { takeOver: true }))
    const made = await keep(row.key, row.name, url, row.events)
    bump()
    return made
  }
  return {
    events: OUTGOING_EVENTS.filter(e => OUT_EVENTS.includes(e.key)),
    facts: {
      get: facts(false),
      initial: facts(true),
      subscribe: changed => {
        const off = useP2p.subscribe(changed)
        heard.add(changed)
        return () => {
          off()
          heard.delete(changed)
        }
      },
    },
    list: async () => {
      const v = view()
      const mine = me()
      const { available, hooks } = await kept()
      return {
        available,
        rows: (v?.outHooks ?? []).map(h => {
          const held = h.keeper === mine ? hooks.find(k => k.hook === h.id) : undefined
          return {
            key: h.id,
            name: h.name,
            url: held?.url ?? '',
            urlHidden: !held,
            events: h.events,
            creator: null,
            by: p2pName(app.memberName(room, h.keeper), h.keeper === mine),
            enabled: held?.enabled ?? false,
            disabledAt: held?.disabled_at ?? null,
            disabledReason: held?.disabled_reason ?? null,
            mine: !!held,
            takesOver: !held,
          } satisfies OutRow
        }),
      }
    },
    create: async f => {
      const id = await p2pServer.createOutHook(room, { name: f.name, events: f.events })
      if (id === null) throw new Error("Couldn't make the webhook")
      try {
        const made = await keep(id, f.name.trim(), f.url.trim(), f.events)
        bump()
        return made
      } catch (e) {
        await p2pServer.changeOutHook(room, id, { remove: true })
        throw e
      }
    },
    update: async (row, f) => {
      refused(await p2pServer.changeOutHook(room, row.key, { name: f.name, events: f.events }))
      if (row.mine) {
        const url = f.url.trim()
        await sendTo(
          account,
          ask.call(ops.update_out_hook, {
            path: { id: (await own(row)).id },
            body: {
              events: f.events,
              ...(url && url !== row.url ? { url } : {}),
            },
          })
        )
      }
      bump()
    },
    enable: async (row, on, url) => {
      if (url !== undefined && on) await takeOver(row, url)
      else
        await sendTo(
          account,
          ask.call(ops.update_out_hook, {
            path: { id: (await own(row)).id },
            body: { enabled: on },
          })
        )
      bump()
    },
    newSecret: async (row, url) => {
      if (url !== undefined) return takeOver(row, url)
      const made = await sendTo(
        account,
        ask.call(ops.reset_out_secret, { path: { id: (await own(row)).id } })
      )
      return { name: row.name, value: made.secret }
    },
    remove: async row => {
      const held = row.mine
        ? (await kept().catch(() => null))?.hooks.find(k => k.hook === row.key)
        : undefined
      refused(await p2pServer.changeOutHook(room, row.key, { remove: true }))
      if (held)
        await sendTo(account, ask.call(ops.delete_out_hook, { path: { id: held.id } })).catch(
          () => {}
        )
      bump()
    },
    test: async row => {
      await sendTo(account, ask.call(ops.test_out_hook, { path: { id: (await own(row)).id } }))
    },
    deliveries: async key => {
      const found = (await kept()).hooks.find(k => k.hook === key)
      return found
        ? sendTo(account, ask.call(ops.list_out_deliveries, { path: { id: found.id } }))
        : []
    },
    menu: (row, x, y) =>
      openActionMenu(
        x,
        y,
        { kind: 'out_webhook', place: P2pRoom.open(app, room), row },
        undefined,
        account,
        app
      ),
  }
}

// The outgoing webhooks of a server or a room.
export const outgoingWebhooks = defineFeature<PlaceOutgoing>('outgoingWebhooks', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
