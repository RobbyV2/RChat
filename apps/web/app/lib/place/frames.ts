import { policyOf } from '../policy'
import { ask, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import type { Page } from '../load'
import type { P2pApp } from '../p2p/app/runtime'
import { FRAME_MODES, FRAMES_PER_ROOM, type FrameLink, type RoomFrame } from '../p2p/room_frames'
import { viewCan } from '../p2p/roles'
import { P } from '../p2p/state'
import { time } from '../platform/time'
import { widgetUrl, type Widget, type WidgetMode } from '../widgets'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'
import { ops } from '../api/gen'

// The frames (widgets) of a server, as one settings section manages them: a channel a page
// outside the app may embed. A hosted server keeps them on its instance. A P2P server names them
// in its own records, and the instance it is published on serves them through its bridge.

export interface FrameChannel {
  key: string
  name: string
  voice: boolean
  forum?: boolean
}

export interface FrameConfig {
  channel: string
  mode: WidgetMode
  enabled: boolean
  composer: boolean
  origins: string[]
}

export interface FrameRow extends FrameConfig {
  key: string
  // The address a page embeds; null while the instance that serves it has not said.
  url: string | null
}

export interface FrameFacts {
  // Why the place has no frames now; null when it has.
  off: string | null
  // Why the reader can't change them; null when they can.
  locked: string | null
  channels: FrameChannel[]
  modes: readonly WidgetMode[]
  // What the place adds under the list.
  note: string | null
  // The most frames the place can have; null without a cap.
  max: number | null
  // Changes when the list may have changed.
  rev: number
}

export interface PlaceFrames {
  facts: Live<FrameFacts>
  page: (cursor: string | null, signal: AbortSignal) => Promise<Page<FrameRow>>
  // Makes a frame (`key` null) or changes one.
  save: (key: string | null, config: FrameConfig) => Promise<FrameRow>
  // Ends the frame's sessions and its private link, and gives the new address. Null where every
  // save does that.
  renew: ((row: FrameRow) => Promise<FrameRow>) | null
  remove: ((row: FrameRow) => Promise<void>) | null
}

export const FRAME_MODE_LABELS: Record<WidgetMode, string> = {
  public_read: 'Public read-only',
  public_chat: 'Public chat',
  members: 'Members only',
  read_link: 'Private read link',
  voice: 'Voice room',
}

const SITE_OFF = 'Widgets are turned off for this site.'
const NEEDS_SERVER = 'Only members with Manage server can change this.'
const NOT_PUBLISHED = 'Publish this server on this site first.'
const ROOM_NOTE =
  'The site this server is published on serves its frames. A frame shows only what the server opens to visitors, except a private read link, which shows its channel to whoever has the link.'
const ANOTHER_TAB = 'This server is open in another tab'
const ADDRESS_TRIES = 8
const ADDRESS_WAIT_MS = 750

const HOSTED_MODES: readonly WidgetMode[] = [
  'public_read',
  'public_chat',
  'members',
  'read_link',
  'voice',
]

const hostedRow = (origin: string, w: Widget): FrameRow => ({
  key: w.id,
  channel: String(w.channel_id),
  mode: w.mode,
  enabled: w.enabled,
  composer: w.composer,
  origins: w.origins,
  url: widgetUrl(origin, w),
})

const hosted = (account: AccountSession, server: string): PlaceFrames => {
  const { store, conn } = account
  const facts = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [
          s.settings.widgets !== false && s.instance?.widgets === true,
          policyOf(s)?.values.widget_create === false,
          s.servers[server]?.channels,
        ] as const
      },
      ([on, restricted, channels]): FrameFacts => ({
        off: on ? null : SITE_OFF,
        locked: restricted ? 'Creating and editing widgets is off for your account.' : null,
        channels: (channels ?? []).map(c => ({
          key: String(c.id),
          name: c.name,
          voice: c.kind === 'voice',
          forum: c.kind === 'forum',
        })),
        modes: HOSTED_MODES,
        note: null,
        max: null,
        rev: 0,
      })
    )
  return {
    facts: {
      get: facts(false),
      initial: facts(true),
      subscribe: changed => store.subscribe(changed),
    },
    page: async (cursor, signal) => {
      const got = await sendTo(
        account,
        ask.call(ops.widget_list, { path: { name: server }, query: { cursor }, signal })
      )
      return { items: got.items.map(w => hostedRow(conn.origin, w)), next: got.next }
    },
    save: async (key, c) =>
      hostedRow(
        conn.origin,
        await sendTo(
          account,
          ask.saveWidget(server, key, {
            channel_id: Number(c.channel),
            mode: c.mode,
            enabled: c.enabled,
            composer: c.composer,
            origins: c.origins,
          })
        )
      ),
    renew: null,
    remove: null,
  }
}

// A number that differs when the text does, to tell one list of records from the next.
const mark = (text: string) => {
  let h = 5381
  for (let i = 0; i < text.length; i++) h = ((h << 5) + h + text.charCodeAt(i)) | 0
  return h >>> 0
}

export const roomFrameRow = (
  origin: string,
  f: RoomFrame,
  links: readonly FrameLink[] | null
): FrameRow => {
  const link = links?.find(l => l.frame === f.id)
  return {
    key: f.id,
    channel: f.ch,
    mode: f.mode,
    enabled: f.on,
    composer: f.composer,
    origins: f.origins,
    url:
      link && (f.mode !== 'read_link' || link.key)
        ? widgetUrl(origin, {
            id: link.id,
            read_key: f.mode === 'read_link' ? (link.key ?? null) : null,
          })
        : null,
  }
}

const peer = (app: P2pApp, room: string): PlaceFrames => {
  const { useP2p, p2pServer } = app
  const account = app.owner
  const origin = account.conn.origin
  const facts = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        const site = initial ? account.store.getInitialState() : account.store.getState()
        return [
          s.servers[room],
          s.bridge,
          site.settings.widgets !== false && site.instance?.widgets === true,
        ] as const
      },
      ([v, bridge, on]): FrameFacts => ({
        off: !on
          ? SITE_OFF
          : !v || !bridge || !v.bridgesIn.includes(bridge.ik)
            ? NOT_PUBLISHED
            : null,
        locked: v && v.me === 'join' && viewCan(v, P.ManageServer) ? null : NEEDS_SERVER,
        channels: (v?.channels ?? []).map(c => ({
          key: c.id,
          name: c.name,
          voice: c.kind === 'voice',
          forum: c.kind === 'forum',
        })),
        modes: FRAME_MODES,
        note: ROOM_NOTE,
        max: FRAMES_PER_ROOM,
        rev: mark(JSON.stringify(v?.frames ?? [])),
      })
    )
  const rows = async () => {
    const frames = useP2p.getState().servers[room]?.frames ?? []
    const links = frames.length ? await p2pServer.frameLinks(room) : []
    return frames.map(f => roomFrameRow(origin, f, links))
  }
  // The row of `key` once the device shows the frame and the instance that serves it gave an
  // address other than `was`; it hears of the frame through its bridge.
  const saved = async (key: string, was: string | null) => {
    for (let tries = 1; ; tries++) {
      const row = (await rows()).find(r => r.key === key)
      if (row && ((row.url !== null && row.url !== was) || !row.enabled)) return row
      if (tries >= ADDRESS_TRIES) {
        if (row) return { ...row, url: row.url === was ? null : row.url }
        throw new Error("Couldn't save the frame")
      }
      await new Promise<void>(resolve => time().after(ADDRESS_WAIT_MS, resolve))
    }
  }
  const publish = async (key: string | null, c: FrameConfig, was: string | null = null) => {
    if (!FRAME_MODES.some(m => m === c.mode)) throw new Error('Choose another kind of access')
    const id = await p2pServer.saveFrame(room, key, {
      ch: c.channel,
      mode: c.mode as RoomFrame['mode'],
      on: c.enabled,
      composer: c.composer,
      origins: c.origins,
      renew: was !== null,
    })
    if (id === null) throw new Error(ANOTHER_TAB)
    return saved(id, was)
  }
  // The local frame revision reaches the picker before its address reaches the bridge.
  // A refresh for that revision must not supersede the completed save with an older link.
  const writing = new Set<Promise<FrameRow>>()
  const save = async (key: string | null, c: FrameConfig, was?: string) => {
    const work = publish(key, c, was)
    writing.add(work)
    try {
      return await work
    } finally {
      writing.delete(work)
    }
  }
  return {
    facts: {
      get: facts(false),
      initial: facts(true),
      subscribe: changed => {
        const stops = [useP2p.subscribe(changed), account.store.subscribe(changed)]
        return () => stops.forEach(stop => stop())
      },
    },
    page: async (_cursor, signal) => {
      signal.throwIfAborted()
      const [items, writes] = await Promise.all([rows(), Promise.allSettled(writing)])
      signal.throwIfAborted()
      for (const result of writes) {
        if (result.status !== 'fulfilled') continue
        const index = items.findIndex(row => row.key === result.value.key)
        if (index >= 0) items[index] = result.value
      }
      return { items, next: null }
    },
    save,
    renew: row => save(row.key, row, row.url ?? ''),
    remove: async row => {
      if ((await p2pServer.saveFrame(room, row.key, { remove: true })) === null)
        throw new Error(ANOTHER_TAB)
    },
  }
}

// The frames of a server, in its settings.
export const frames = defineFeature<PlaceFrames>('frames', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
