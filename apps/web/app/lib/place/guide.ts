import { createStore } from 'zustand/vanilla'
import type { JoinSteps, MyJoining, OnboardingConfig, OnboardingSource } from '../automation_source'
import { fromStore } from './live'
import {
  hasWelcome,
  initialGuide,
  localProgress,
  updateGuide,
  type GuidePage,
  type GuideProgress,
  type GuideState,
  type GuideUpdate,
  type LocalGuide,
} from '../server_onboarding'
import { memberOf } from '../p2p/state'
import type { P2pRoom } from './place'
import { arr, bool, choice, obj, str } from '../schema'

type State = { data: GuideState | null; page: GuidePage | null }
type Save = (change: GuideUpdate) => Promise<void>

export function serverGuide(
  source: OnboardingSource,
  steps: JoinSteps,
  save: Save,
  onDevice?: (config: OnboardingConfig, me: MyJoining) => Promise<GuideProgress>
) {
  const state = createStore<State>(() => ({ data: null, page: null }))
  let version = 0
  const refresh = async () => {
    const request = ++version
    const { config, enabled, me: hosted } = await source.load()
    const me = enabled ? (hosted ?? (onDevice ? await steps.mine() : undefined)) : undefined
    const progress = me && (onDevice ? await onDevice(config, me) : me.guide)
    if (version !== request) return
    if (!me || !progress) {
      state.setState({ data: null, page: null })
      return
    }
    const page = state.getState().page
    state.setState({
      data: { config, me, progress },
      page:
        me.state !== 'in'
          ? null
          : (page ?? (progress.welcomeDue && hasWelcome(config) ? 'welcome' : null)),
    })
  }
  return {
    data: fromStore(state, s => s.data),
    page: fromStore(state, s => s.page),
    refresh,
    open: (page: GuidePage | null) => {
      state.setState({ page })
      if (page) void refresh().catch(() => {})
    },
    update: async (change: GuideUpdate) => {
      await save(change)
      await refresh()
    },
  }
}

const localGuide = obj({
  mode: choice('all', 'picked'),
  show: arr(str()),
  hide: arr(str()),
  done: arr(str()),
  seen: bool,
})

// Use the identity's own database. Channel preferences and to-dos never travel in room docs.
export function roomGuide({ app, room }: P2pRoom, source: OnboardingSource, steps: JoinSteps) {
  const host = () => {
    const h = app.p2pServer.onboardingHost()
    if (!h) throw new Error('Open this server in the tab that runs your P2P servers')
    return h
  }
  const key = () => 'onboarding-guide:' + host().me + ':' + room
  const read = async (): Promise<LocalGuide | null> => {
    const saved = localGuide.parse(await host().db.get('meta', key()))
    return saved.ok ? saved.value : null
  }
  const write = async (value: LocalGuide) => {
    await host().db.put('meta', value, key())
  }
  const save: Save = async change => {
    const prev = await read()
    if (prev) await write(updateGuide(prev, change))
  }
  return serverGuide(source, steps, save, async (config, me) => {
    const h = host()
    let local = await read()
    if (!local) {
      const state = h.sumOf(room)
      const join = memberOf(state, h.me)?.joinTs
      const current = (await h.docs.roomDocs(room)).onboarding.requirements
      const posted = current && (await h.db.get('events', current.event))?.effTs
      const existing =
        state.owners.includes(h.me) || (me.state === 'in' && !!posted && !!join && join < posted)
      local = initialGuide(config, existing)
      await write(local)
    }
    const { chat } = app.useP2p.getState()
    if (chat?.room === room && chat.ch && !chat.loading) {
      const done = new Set(local.done)
      for (const t of config.welcome?.todos ?? []) {
        if (!t.id || t.channel !== chat.ch) continue
        if (
          t.kind === 'read_channel' ||
          (t.kind === 'post_in' && chat.messages.some(m => m.sender === h.me))
        )
          done.add(t.id)
      }
      if (done.size !== local.done.length) {
        local = { ...local, done: [...done] }
        await write(local)
      }
    }
    return localProgress(config, me, local)
  })
}
