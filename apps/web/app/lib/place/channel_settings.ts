import type { AccountSession } from '../client/session'
import { limitsOf, voiceUserLimitMax } from '../instance_limits'
import { AGREED } from '../p2p/limits'
import { fieldMax } from '../p2p/event_v2'
import { voiceNotice } from '../p2p/voice'
import type { P2pApp } from '../p2p/app/runtime'
import { viewCan } from '../p2p/roles'
import { ownsP2pServer } from '../p2p/server/types'
import { P } from '../p2p/state'
import { canDeleteChannel, NAME_MAX } from '../rules'
import { myPerms, myTimeoutEnds } from '../selectors'
import { errorText } from '../slices/ctx'
import { TOPIC_MAX } from '../topic'
import { Perm, hasPerm } from '../types'
import { voiceLimitProblem } from '../voice_capacity'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'

// A channel as a server's settings list it.
export interface ChannelRow {
  key: string
  kind: 'text' | 'voice'
  name: string
  topic: string
  private: boolean
  // Slow mode, in seconds; 0 for none.
  slow: number
  // Voice connections allowed by this channel; 0 is unlimited.
  userLimit: number
  memberPosts: boolean | null
  announcement: boolean | null
  autoPublish: boolean
  followsMax: number | null
  // The switches the place has for it; null where it has none.
  sensitive: boolean | null
  textOnly: boolean | null
  deletable: boolean
}

export interface CategoryRow {
  key: string
  name: string
  // How many of its channels follow its permissions.
  synced: number
}

export interface ChannelSettingsState {
  ready: boolean
  // Whether the reader may change channels; the line that says why not, where they may not.
  canManage: boolean
  locked: string | null
  // The names are the reader's own text.
  own: boolean
  nameMax: number
  topicMax: number
  maxUserLimit: number
  maxFollows: number
  // Slow mode is set here (else it is only shown).
  slowmode: boolean
  categories: CategoryRow[]
  rows: ChannelRow[]
  // What the section says under the list.
  notes: string[]
}

export interface ChannelSettings {
  state: Live<ChannelSettingsState>
  rename: (key: string, name: string) => Promise<string | null>
  setTopic: (key: string, topic: string) => Promise<string | null>
  setAnnouncement: (
    key: string,
    change: { announcement?: boolean; autoPublish?: boolean }
  ) => Promise<string | null>
  setMemberPosts: (key: string, on: boolean) => Promise<string | null>
  setFollowsMax: (key: string, limit: number | null) => Promise<string | null>
  setSensitive: (key: string, on: boolean) => void
  setTextOnly: (key: string, on: boolean) => void
  setSlowmode: (key: string, seconds: number, checked?: boolean) => Promise<void>
  setUserLimit: (key: string, limit: number) => Promise<string | null>
  // Asks, then deletes.
  remove: (key: string) => void
  create: (name: string, kind: 'text' | 'voice', checked?: boolean) => Promise<void>
  createCategory: (name: string) => void
}

const WAITING: ChannelSettingsState = {
  ready: false,
  canManage: false,
  locked: null,
  own: false,
  nameMax: NAME_MAX,
  topicMax: TOPIC_MAX,
  maxUserLimit: voiceUserLimitMax(null),
  maxFollows: limitsOf(null).follows_per_channel,
  slowmode: false,
  categories: [],
  rows: [],
  notes: [],
}

const failed = (change: Promise<unknown>) =>
  change.then(
    () => null,
    (e: unknown) => errorText(e)
  )

const setVoiceLimit =
  (
    read: () => ChannelSettingsState,
    save: ChannelSettings['setUserLimit']
  ): ChannelSettings['setUserLimit'] =>
  async (key, limit) => {
    const state = read()
    if (!state.canManage) return 'You need Manage channels to change the participant limit.'
    if (!state.rows.some(row => row.key === key && row.kind === 'voice'))
      return 'Choose a voice channel.'
    return voiceLimitProblem(limit, state.maxUserLimit) ?? save(key, limit)
  }

const hosted = (account: AccountSession, server: string): ChannelSettings => {
  const { store } = account
  const done = account.lifetime.inSession(() => {})
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        const detail = s.servers[server]
        const perms =
          s.me && !s.me.is_site_admin && myTimeoutEnds(s, server) === null
            ? (detail?.my_perms ?? myPerms(s, server))
            : myPerms(s, server)
        return [
          detail,
          perms,
          s.me,
          voiceUserLimitMax(s.instance),
          limitsOf(s.instance).follows_per_channel,
        ] as const
      },
      ([detail, perms, me, maxUserLimit, maxFollows]): ChannelSettingsState => {
        if (!detail) return WAITING
        const canManage = hasPerm(perms, Perm.ManageChannels)
        return {
          ready: true,
          canManage,
          locked: canManage ? null : 'Only members with Manage channels can change channels.',
          own: me !== null && detail.creator === me.username,
          nameMax: NAME_MAX,
          topicMax: TOPIC_MAX,
          maxUserLimit,
          maxFollows,
          slowmode: true,
          categories: (detail.categories ?? []).map(c => ({
            key: String(c.id),
            name: c.name,
            synced: detail.channels.filter(x => x.category_id === c.id && x.perm_sync).length,
          })),
          rows: detail.channels.map(c => ({
            key: String(c.id),
            kind: c.kind === 'voice' ? 'voice' : 'text',
            name: c.name,
            topic: c.topic ?? '',
            private: !!c.restrict_view,
            slow: c.slowmode_seconds ?? 0,
            userLimit: c.user_limit ?? 0,
            memberPosts: c.kind === 'text' ? (c.member_posts ?? null) : null,
            announcement: c.kind === 'text' ? (c.announcement ?? null) : null,
            autoPublish: c.auto_publish === true,
            followsMax: c.follows_max ?? null,
            sensitive: c.sensitive === true,
            textOnly: c.kind === 'text' ? c.text_only === true : null,
            deletable: canManage && canDeleteChannel(detail.channels, c),
          })),
          notes: [],
        }
      }
    )
  const channel = (key: string) =>
    store.getState().servers[server]?.channels.find(c => String(c.id) === key)
  const get = state(false)
  return {
    state: {
      get,
      initial: state(true),
      subscribe: changed => store.subscribe(changed),
    },
    rename: (key, name) => failed(store.getState().renameChannel(Number(key), name)),
    setTopic: (key, topic) => store.getState().setChannelTopic(server, Number(key), topic),
    setAnnouncement: (key, change) =>
      store.getState().setChannelIntake(server, Number(key), {
        announcement: change.announcement,
        auto_publish: change.autoPublish,
      }),
    setMemberPosts: (key, on) =>
      store.getState().setChannelIntake(server, Number(key), { member_posts: on }),
    setFollowsMax: (key, limit) =>
      store.getState().setChannelIntake(server, Number(key), { follows_max: limit }),
    setSensitive: (key, on) =>
      void store.getState().setChannelSensitive(server, Number(key), on).then(done),
    setTextOnly: (key, on) =>
      void store.getState().setChannelTextOnly(server, Number(key), on).then(done),
    setSlowmode: (key, seconds, checked) =>
      store.getState().setSlowmode(Number(key), seconds, checked),
    setUserLimit: setVoiceLimit(get, (key, limit) =>
      store.getState().setVoiceUserLimit(server, Number(key), limit)
    ),
    remove: key => {
      const c = channel(key)
      if (!c) return
      store.getState().askConfirm({
        title: 'Delete Channel',
        body: `Delete ${c.kind === 'voice' ? c.name : `#${c.name}`} and everything in it?`,
        confirm: 'Delete',
        action: () => void store.getState().deleteChannel(c.id),
      })
    },
    create: (name, kind, checked) =>
      store.getState().createChannel(server, name, kind, null, false, checked),
    createCategory: name => void store.getState().createCategory(server, name),
  }
}

const peer = (app: P2pApp, room: string): ChannelSettings => {
  const { useP2p, p2p, p2pServer } = app
  const view = () => useP2p.getState().servers[room]
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        const { server, display } = p2p.limits()
        const account = initial ? app.owner.store.getInitialState() : app.owner.store.getState()
        return [
          s.servers[room],
          s.me,
          server.nameMax,
          fieldMax(display.topic),
          voiceUserLimitMax(account.instance),
        ] as const
      },
      ([v, me, nameMax, topicMax, maxUserLimit]): ChannelSettingsState => {
        if (!v) return WAITING
        const edit = viewCan(v, P.ManageChannels)
        const shown = v.channels.filter(c => c.kind === 'text' || c.kind === 'voice')
        const texts = shown.filter(c => c.kind === 'text').length
        return {
          ready: true,
          canManage: edit,
          locked: edit ? null : 'Only members with Manage channels can change channels.',
          own: ownsP2pServer(v, me),
          nameMax,
          topicMax,
          maxUserLimit,
          maxFollows: AGREED.followsPerChannel,
          slowmode: true,
          categories: edit
            ? v.categories.map(c => ({
                key: c.id,
                name: c.name,
                synced: v.channels.filter(x => x.cat === c.id && x.sync).length,
              }))
            : [],
          rows: shown.map(c => ({
            key: c.id,
            kind: c.kind === 'voice' ? 'voice' : 'text',
            name: c.name,
            topic: c.topic ?? '',
            private: !!c.restrict_view,
            slow: c.slow ?? 0,
            userLimit: c.userLimit ?? 0,
            memberPosts: c.kind === 'text' ? c.memberPosts !== false : null,
            announcement: c.kind === 'text' ? c.announcement === true : null,
            autoPublish: c.autoPublish === true,
            followsMax: c.followsMax ?? null,
            sensitive: null,
            textOnly: c.kind === 'text' && v.textOnlyChannels ? c.text_only === true : null,
            deletable: edit && (c.kind === 'voice' || texts > 1),
          })),
          notes: [
            ...(edit && !v.textOnlyChannels && !v.readOnly
              ? ['Text-only channels need an upgraded server. An owner upgrades it in Overview.']
              : []),
            voiceNotice(p2p.limits().voice),
          ],
        }
      }
    )
  const channel = (key: string) => view()?.channels.find(c => c.id === key)
  const get = state(false)
  return {
    state: {
      get,
      initial: state(true),
      subscribe: changed => {
        const stops = [useP2p.subscribe(changed), app.owner.store.subscribe(changed)]
        return () => stops.forEach(stop => stop())
      },
    },
    rename: (key, name) => {
      const c = channel(key)
      return c
        ? failed(p2pServer.editChannel(room, key, { name, topic: c.topic ?? '' }))
        : Promise.resolve(null)
    },
    setTopic: (key, topic) => {
      const c = channel(key)
      return c
        ? failed(p2pServer.editChannel(room, key, { name: c.name, topic }, true))
        : Promise.resolve(null)
    },
    setAnnouncement: (key, change) =>
      p2pServer.setAnnouncement(room, key, {
        ...(change.announcement === undefined ? {} : { on: change.announcement }),
        ...(change.autoPublish === undefined ? {} : { auto: change.autoPublish }),
      }),
    setMemberPosts: (key, on) => p2pServer.setChannelIntake(room, key, { members: on }),
    setFollowsMax: (key, limit) => p2pServer.setChannelIntake(room, key, { max: limit }),
    setSensitive: () => {},
    setTextOnly: (key, on) => void p2pServer.editChannel(room, key, { text_only: on }),
    setSlowmode: async (key, seconds, checked) =>
      void (await p2pServer.editChannel(room, key, { slow: seconds }, checked)),
    setUserLimit: setVoiceLimit(get, (key, limit) =>
      failed(p2pServer.editChannel(room, key, { userLimit: limit }, true))
    ),
    remove: key => {
      const c = channel(key)
      if (!c) return
      app.owner.store.getState().askConfirm({
        title: 'Delete Channel',
        body:
          c.kind === 'voice'
            ? `Delete ${c.name}?`
            : `Delete #${c.name}? Its messages stay on members' devices but can't be opened.`,
        confirm: 'Delete',
        action: () => void p2pServer.removeChannel(room, key),
      })
    },
    create: async (name, kind, checked) =>
      void (await p2pServer.addChannel(room, name, kind, checked)),
    createCategory: name => void p2pServer.createCategory(room, name),
  }
}

// The channels and categories of a server or a room as its settings change them.
export const channelSettings = defineFeature<ChannelSettings>('channelSettings', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
