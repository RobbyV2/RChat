import { ask, sendTo } from '../asks'
import {
  hostedJoinSteps,
  hostedOnboarding,
  hostedWaiting,
  p2pJoinSteps,
  p2pOnboarding,
  p2pWaiting,
  type JoinSteps,
  type OnboardingSource,
  type WaitingList,
} from '../automation_source'
import { runGate, type GateProgress, type GateSetup } from '../p2p/member_gate'
import { ROLES } from '../p2p/acl/rules'
import { viewCan } from '../p2p/roles'
import { managesAutomationsIn } from '../p2p/state'
import { myPerms } from '../selectors'
import { Perm, hasPerm } from '../types'
import { defineFeature, featureAt, isUnsupported, notInDms } from './feature'
import { constant, fromStore, type Live } from './live'
import type { HostedServer, P2pRoom } from './place'
import { ops } from '../api/gen'
import { roomGuide, serverGuide } from './guide'
import { pendingAnswers, clearAnswers } from '../widget_join'
import type { Application, QuickAnswers } from '../onboarding_steps'
import type { OnboardingConfig } from '../automation_source'
import { proveMembership } from './onboarding_proof'

// A server's onboarding as its screens use it, the same on both sides: the config (read, saved,
// asked again), the viewer's own way in, and the waiting list its moderators act on. Ids are
// strings here; a hosted server's are numbers on the wire.

export interface Named {
  id: string
  name: string
}

export interface OnboardingAt {
  side: 'hosted' | 'p2p'
  source: OnboardingSource
  steps: JoinSteps
  prove?: (signal: AbortSignal, progress: (fraction: number) => void) => Promise<void>
  setupTotp?: () => void
  widget?: {
    draft(config: OnboardingConfig): QuickAnswers | null
    clear(): void
    submit(steps: QuickAnswers): Promise<void>
  }
  guide: ReturnType<typeof serverGuide>
  threadChannel: Live<string | null>
  waiting: WaitingList
  revision: Live<number>
  waitingCount: Live<number | null>
  readCount(): () => void
  openWaiting(): void
  // The viewer may change the onboarding.
  manages: Live<boolean>
  // The viewer may let people in and send them to the waiting room.
  moderates: Live<boolean>
  restores: Live<boolean>
  // The roles a config may name (not @everyone), and the text channels.
  roles: () => Named[]
  textChannels: () => Named[]
  // An id of this side as a config holds it.
  wireId: (id: string) => string | number
  // P2P: sets up the Member role (give it to everyone in, then take the bits off @everyone).
  gate: ((setup: GateSetup, onStep?: (p: GateProgress) => void) => Promise<GateProgress>) | null
}

export type OnboardingPlace = HostedServer | P2pRoom

const hosted = (place: HostedServer): OnboardingAt => {
  const { account, server } = place
  const { store } = account
  const api = {
    serverOnboarding: (name: string) =>
      sendTo(account, ask.call(ops.get_onboarding, { path: { name } })),
    saveServerOnboarding: (name: string, config: import('../api/gen').OnboardingConfig) =>
      sendTo(account, ask.call(ops.put_onboarding, { path: { name }, body: config })),
    askToAgreeAgain: (name: string, hold: boolean) =>
      sendTo(account, ask.call(ops.reprompt, { path: { name }, body: { hold } })),
    agreeServerRules: (name: string, version: number) =>
      sendTo(account, ask.call(ops.agree_rules, { path: { name }, body: { version } })),
    answerServerOnboarding: (
      name: string,
      answers: Record<string, string[]>,
      application?: Application
    ) =>
      sendTo(
        account,
        ask.call(ops.put_answers, { path: { name }, body: { answers, application } })
      ),
    checkServerOnboarding: (name: string) =>
      sendTo(account, ask.call(ops.check_onboarding, { path: { name } })),
    waitingMembers: (name: string, cursor?: string) =>
      sendTo(account, ask.call(ops.list_waiting, { path: { name }, query: { cursor } })),
    letInAll: (name: string, before: number) =>
      sendTo(account, ask.call(ops.admit_all, { path: { name }, body: { before } })),
    restore: (name: string, username: string) =>
      sendTo(account, ask.call(ops.restore_quarantine, { path: { name, username } })),
    letIn: (name: string, username: string, anyway: boolean) =>
      sendTo(account, ask.call(ops.admit, { path: { name, username }, body: { anyway } })),
    sendToWaitingRoom: (name: string, username: string, reason?: string) =>
      sendTo(
        account,
        ask.call(ops.hold, { path: { name, username }, body: reason ? { reason } : {} })
      ),
  }
  const detail = () => store.getState().servers[server]
  const waiting = hostedWaiting(api, server)
  const source = hostedOnboarding(api, server)
  const steps = hostedJoinSteps(api, server)
  return {
    side: 'hosted',
    prove: (signal, progress) => proveMembership(account, server, signal, progress),
    setupTotp: () =>
      store.getState().openDialog({ kind: 'settings', section: 'security', focus: 'totp_on' }),
    source,
    steps,
    threadChannel: fromStore(store, s =>
      s.panel?.kind === 'thread' && s.panel.root.channel_id !== null
        ? String(s.panel.root.channel_id)
        : null
    ),
    guide: serverGuide(source, steps, async change => {
      const path = { name: server }
      if ('seen' in change) await sendTo(account, ask.call(ops.see_welcome, { path }))
      else if ('todo' in change)
        await sendTo(account, ask.call(ops.complete_todo, { path: { ...path, id: change.todo } }))
      else
        await sendTo(
          account,
          ask.call(ops.pick_channels, {
            path,
            body: {
              mode: change.mode,
              show: change.show.map(Number),
              hide: change.hide.map(Number),
            },
          })
        )
    }),
    waiting,
    revision: fromStore(store, s => s.onboardingUpdates[server]?.revision ?? 0),
    waitingCount: fromStore(store, s => s.onboardingUpdates[server]?.pending ?? null),
    readCount() {
      const current = store.getState()
      if (
        current.onboardingUpdates[server]?.pending !== undefined ||
        !hasPerm(myPerms(current, server), Perm.Kick)
      )
        return () => {}
      let active = true
      void waiting.list().then(
        rows => {
          if (!active) return
          store.setState(s => {
            const old = s.onboardingUpdates[server]
            return old?.pending !== undefined || !hasPerm(myPerms(s, server), Perm.Kick)
              ? {}
              : {
                  onboardingUpdates: {
                    ...s.onboardingUpdates,
                    [server]: { ...old, pending: rows.length },
                  },
                }
          })
        },
        () => {}
      )
      return () => {
        active = false
      }
    },
    openWaiting: () =>
      store.getState().openDialog({ kind: 'server_settings', server, section: 'onboarding' }),
    manages: fromStore(store, s => {
      const perms = myPerms(s, server)
      return hasPerm(perms, Perm.ManageAutomations) && hasPerm(perms, Perm.ManageChannels)
    }),
    moderates: fromStore(store, s => hasPerm(myPerms(s, server), Perm.Kick)),
    restores: fromStore(store, s => hasPerm(myPerms(s, server), Perm.ManageAdmins)),
    roles: () => (detail()?.roles ?? []).map(r => ({ id: String(r.id), name: r.name })),
    textChannels: () =>
      (detail()?.channels ?? [])
        .filter(c => c.kind === 'text')
        .map(c => ({ id: String(c.id), name: c.name })),
    wireId: id => Number(id),
    gate: null,
  }
}

// The servers this tab runs; another tab running them refuses here.
const ELSEWHERE = 'Open this server in the tab that runs your P2P servers'

const peer = (place: P2pRoom): OnboardingAt => {
  const { app, room } = place
  const host = () => {
    const s = app.p2pServer.onboardingHost()
    if (!s) throw new Error(ELSEWHERE)
    return s
  }
  const through = {
    get me() {
      return host().me
    },
    get local() {
      return host().local
    },
    sumOf: (r: string) => host().sumOf(r),
    docs: { roomDocs: (r: string) => host().docs.roomDocs(r) },
    postDoc: (r: string, kind: 'onb', ch: string, c: Record<string, unknown>) =>
      host().postDoc(r, kind, ch, c),
    admission: {
      myAdmission: (r: string) => host().admission.myAdmission(r),
      answer: (
        r: string,
        v: number | null,
        a: Record<string, string[]> | null,
        application?: Application
      ) => host().admission.answer(r, v, a, application),
      waitingList: (r: string) => host().admission.waitingList(r),
      letIn: (r: string, ik: string) => host().admission.letIn(r, ik),
      restore: (r: string, ik: string) => host().admission.restore(r, ik),
      letInAll: (r: string, before: number) => host().admission.letInAll(r, before),
      holdMember: (r: string, ik: string, reason?: string) =>
        host().admission.holdMember(r, ik, reason),
    },
  }
  const view = () => app.useP2p.getState().servers[room]
  const nameOf = (ik: string) => app.memberName(room, ik)
  const source = p2pOnboarding(through, room)
  const steps = p2pJoinSteps(through, room)
  return {
    side: 'p2p',
    widget: {
      draft: config => pendingAnswers(app, room, config),
      clear: () => clearAnswers(app, room),
      submit: async steps => {
        await host().admission.answer(room, steps.rules_version, steps.answers, steps.application)
        clearAnswers(app, room)
      },
    },
    source,
    steps,
    guide: roomGuide(place, source, steps),
    threadChannel: fromStore(app.useP2p, s => (s.thread?.room === room ? s.thread.ch : null)),
    waiting: p2pWaiting(through, room, nameOf),
    revision: constant(0),
    waitingCount: fromStore(app.useP2p, s => s.servers[room]?.waitingCount ?? null),
    readCount: () => () => {},
    openWaiting: () => app.p2p.openDialog({ kind: 'server_settings', room, tab: 'onboarding' }),
    manages: fromStore(app.useP2p, s => {
      const h = app.p2pServer.onboardingHost()
      return !!s.me && !!s.servers[room] && !!h && managesAutomationsIn(h.sumOf(room), s.me)
    }),
    restores: fromStore(app.useP2p, s => {
      const v = s.servers[room]
      return !!v && viewCan(v, ROLES)
    }),
    moderates: fromStore(app.useP2p, s => {
      const v = s.servers[room]
      return !!v && viewCan(v, ROLES)
    }),
    roles: () => (view()?.roles ?? []).map(r => ({ id: r.id, name: r.name })),
    textChannels: () =>
      (view()?.channels ?? [])
        .filter(c => c.kind === 'text')
        .map(c => ({ id: c.id, name: c.name })),
    wireId: id => id,
    gate: (setup, onStep) => runGate(host(), room, setup, 50, onStep),
  }
}

export const onboarding = defineFeature<OnboardingAt>('onboarding', {
  hostedServer: hosted,
  p2pRoom: peer,
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})

// The onboarding of a server or a room, which both have.
export const onboardingOf = (place: OnboardingPlace): OnboardingAt => {
  const here = featureAt(onboarding, place)
  if (isUnsupported(here)) throw new Error(here.line)
  return here
}
