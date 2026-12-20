import { ops } from '../api/gen'
import { ask, operation, sendTo } from '../asks'
import {
  hostedAutomations,
  p2pAutomations,
  type AutomationSource,
  type P2pAutomationHost,
} from '../automation_source'
import { validateHosted, validateP2p, type Problem } from '../automation'
import { p2pName, personCalled, type NameValue } from '../names'
import { MENTION, RULES_VERSION } from '../p2p/acl/rules'
import { mayRemember } from '../p2p/server/memory_runs'
import { isOwner, managesAutomationsIn } from '../p2p/state'
import type { PanelPick } from '../automation_builder'
import { myPerms, serverAdminPerms } from '../selectors'
import { Perm, hasPerm } from '../types'
import { defineFeature, featureAt, isUnsupported, notInDms } from './feature'
import { constant, fromStore, type Live } from './live'
import type { HostedServer, P2pRoom } from './place'

// A server's automations as its screens use them, the same on both sides: the list and what
// changes it, who may change and lock them, and the channels and roles a builder names. Ids are
// strings here; a hosted server's are numbers on the wire.

export interface Named {
  id: string
  name: string
}

export interface PlaceChannel extends Named {
  kind: 'text' | 'voice'
}

export interface AutomationsAt {
  side: 'hosted' | 'p2p'
  source: AutomationSource
  // The viewer may change the server's automations.
  manages: Live<boolean>
  // The viewer may lock one so only they change it: the server's creator, or a P2P owner.
  locks: Live<boolean>
  // The viewer may turn role memory on or off.
  remembers: Live<boolean>
  // Counts up when the automations change elsewhere.
  changed: Live<number>
  // Who a new automation runs as: the viewer.
  me: () => NameValue
  // Who an automation runs as, by its owner (a username, or a P2P member's key).
  ownerName: (owner: string) => NameValue
  roles: () => PanelPick[]
  channels: () => PlaceChannel[]
  categories: () => Named[]
  webhooks?: () => Promise<Named[]>
  // An id of this side as an automation holds it.
  wireId: (id: string) => string | number
  // What the shared rules find wrong with an automation here, its channels, roles and owner
  // aside. The rules must be loaded (`ready`).
  validate: (body: Record<string, unknown>) => Problem[]
  // Who a sample event is by: the viewer, or a member by name.
  myKey: () => string
  memberKey: (name: string) => string
}

export type AutomationsPlace = HostedServer | P2pRoom

const problemsOf = (out: { ok: unknown } | { problems: Problem[] }) =>
  'problems' in out ? out.problems : []

const textOrVoice = (kind: string): kind is PlaceChannel['kind'] =>
  kind === 'text' || kind === 'voice'

const hosted = (place: HostedServer): AutomationsAt => {
  const { account, server } = place
  const { store } = account
  const api = {
    automations: (name: string) =>
      sendTo(account, ask.call(ops.list_automations, { path: { name } })),
    createAutomation: (name: string, body: Record<string, unknown>) =>
      sendTo(account, ask.call(ops.create_automation, { path: { name }, body: { body } })),
    updateAutomation: (
      name: string,
      id: number,
      change: { enabled?: boolean; body?: Record<string, unknown> }
    ) => sendTo(account, ask.call(ops.update_automation, { path: { name, id }, body: change })),
    deleteAutomation: (name: string, id: number) =>
      sendTo(account, ask.call(ops.delete_automation, { path: { name, id } })),
    takeOverAutomation: (name: string, id: number) =>
      sendTo(account, ask.call(ops.take_over_automation, { path: { name, id } })),
    pauseAutomations: (name: string, paused: boolean) =>
      sendTo(account, ask.call(ops.pause_automations, { path: { name }, body: { paused } })),
    automationRuns: (name: string, id: number) =>
      sendTo(account, ask.call(ops.list_runs, { path: { name, id }, query: {} })),
    tryAutomation: (name: string, body: Record<string, unknown>, event: Record<string, unknown>) =>
      sendTo(account, ask.call(ops.try_automation, { path: { name }, body: { body, event } })),
    setRoleMemory: (name: string, on: boolean) =>
      sendTo(account, ask.call(ops.set_role_memory, { path: { name }, body: { on } })),
    postRolePanel: (name: string, id: number) =>
      sendTo(account, operation(ops.post_role_panel, { path: { name, id } })),
  }
  const detail = () => store.getState().servers[server]
  return {
    side: 'hosted',
    source: hostedAutomations(api, server),
    manages: fromStore(
      store,
      s =>
        server !== 'rchat' &&
        s.settings.automations !== false &&
        hasPerm(serverAdminPerms(s, server), Perm.ManageAutomations)
    ),
    locks: fromStore(store, s => {
      const creator = s.servers[server]?.creator ?? null
      const me = s.me?.username ?? null
      return creator !== null ? creator === me : hasPerm(myPerms(s, server), Perm.DeleteServer)
    }),
    remembers: fromStore(store, s => {
      const perms = myPerms(s, server)
      return hasPerm(perms, Perm.ManageAutomations) && hasPerm(perms, Perm.ManageAdmins)
    }),
    changed: fromStore(store, s => s.automationsRev[server] ?? 0),
    me: () => {
      const me = store.getState().me
      return personCalled(me?.display_name ?? me?.username ?? '', me?.username ?? null, true)
    },
    ownerName: owner => personCalled(owner, owner),
    roles: () =>
      (detail()?.roles ?? []).map(r => ({
        id: String(r.id),
        name: r.name,
        privileged: (r.perms & ~Perm.MentionEveryone) !== 0n,
      })),
    channels: () =>
      (detail()?.channels ?? []).flatMap(c =>
        textOrVoice(c.kind) ? [{ id: String(c.id), name: c.name, kind: c.kind }] : []
      ),
    categories: () => (detail()?.categories ?? []).map(c => ({ id: String(c.id), name: c.name })),
    webhooks: async () => {
      const { available, webhooks } = await sendTo(
        account,
        ask.call(ops.list_outgoing, { path: { name: server } })
      )
      return available
        ? webhooks
            .filter(h => h.enabled && h.creator && h.events.includes('automation.action'))
            .map(h => ({ id: String(h.id), name: h.name }))
        : []
    },
    wireId: id => Number(id),
    validate: body => problemsOf(validateHosted(body)),
    myKey: () => store.getState().me?.username ?? '',
    memberKey: name => name.trim().toLowerCase(),
  }
}

// The servers this tab runs; another tab running them refuses here.
const ELSEWHERE = 'Open this server in the tab that runs your P2P servers'

const peer = (place: P2pRoom): AutomationsAt => {
  const { app, room } = place
  const host = (): P2pAutomationHost => {
    const s = app.p2pServer.automationsHost()
    if (!s) throw new Error(ELSEWHERE)
    return s
  }
  const through: P2pAutomationHost = {
    get me() {
      return host().me
    },
    get local() {
      return host().local
    },
    sumOf: r => host().sumOf(r),
    docs: { roomDocs: r => host().docs.roomDocs(r) },
    postDoc: (r, kind, ch, c) => host().postDoc(r, kind, ch, c),
    emitter: {
      setAutomationsPaused: (r, paused) => host().emitter.setAutomationsPaused(r, paused),
      setRoleMemory: (r, on) => host().emitter.setRoleMemory(r, on),
    },
    runLog: { runsOf: (r, id) => host().runLog.runsOf(r, id) },
    tryDoc: (r, body, event) => host().tryDoc(r, body, event),
    presses: { postPanel: (r, doc) => host().presses.postPanel(r, doc) },
    memory: { memorySetter: r => host().memory.memorySetter(r) },
  }
  const view = () => app.useP2p.getState().servers[room]
  const nameOf = (ik: string) => view()?.members.find(m => m.ik === ik)?.name ?? ik.slice(0, 8)
  const mine = (test: (h: P2pAutomationHost, me: string) => boolean) =>
    fromStore(app.useP2p, s => {
      const h = app.p2pServer.automationsHost()
      return !!s.me && !!s.servers[room] && !!h && test(h, s.me)
    })
  return {
    side: 'p2p',
    source: p2pAutomations(through, room),
    manages: mine((h, me) => managesAutomationsIn(h.sumOf(room), me)),
    locks: mine((h, me) => isOwner(h.sumOf(room), me)),
    remembers: mine((h, me) => mayRemember(h.sumOf(room), me)),
    changed: constant(0),
    me: () => p2pName(nameOf(app.useP2p.getState().me ?? ''), true),
    ownerName: owner => p2pName(nameOf(owner)),
    roles: () =>
      (view()?.roles ?? []).map(r => ({
        id: r.id,
        name: r.name,
        privileged: (r.bits & ~MENTION) !== 0,
      })),
    channels: () =>
      (view()?.channels ?? []).flatMap(c =>
        textOrVoice(c.kind) ? [{ id: c.id, name: c.name, kind: c.kind }] : []
      ),
    categories: () => (view()?.categories ?? []).map(c => ({ id: c.id, name: c.name })),
    webhooks: async () =>
      (view()?.outHooks ?? [])
        .filter(h => h.events.includes('automation.action'))
        .map(h => ({ id: h.id, name: h.name })),
    wireId: id => id,
    validate: body => problemsOf(validateP2p(body, host().sumOf(room).rules ?? RULES_VERSION)),
    myKey: () => app.useP2p.getState().me ?? '',
    memberKey: name => {
      const want = name.trim().toLowerCase()
      return (
        view()?.members.find(m => m.ik === name.trim() || m.name.toLowerCase() === want)?.ik ??
        name.trim()
      )
    },
  }
}

export const automations = defineFeature<AutomationsAt>('automations', {
  hostedServer: hosted,
  p2pRoom: peer,
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})

// The automations of a server or a room, which both have.
export const automationsOf = (place: AutomationsPlace): AutomationsAt => {
  const here = featureAt(automations, place)
  if (isUnsupported(here)) throw new Error(here.line)
  return here
}

export const editAutomation = (place: AutomationsPlace, id: string) => {
  if (!automationsOf(place).manages.get()) return null
  return () => {
    if (place.kind === 'hostedServer')
      place.account.store.getState().openDialog({
        kind: 'server_settings',
        server: place.server,
        section: 'automations',
        automation: id,
      })
    else
      place.app.p2p.openDialog({
        kind: 'server_settings',
        room: place.room,
        tab: 'automations',
        automation: id,
      })
  }
}

export const requestedAutomation = (place: AutomationsPlace) => {
  if (place.kind === 'hostedServer') {
    const at = place.account.store.getState().activeDialog
    return at?.kind === 'server_settings' && at.server === place.server ? at.automation : undefined
  }
  const at = place.app.useP2p.getState().dialog
  return at?.kind === 'server_settings' && at.room === place.room ? at.automation : undefined
}

// Once the section is open, navigating back to it should show the list.
export const clearRequestedAutomation = (place: AutomationsPlace, id: string) => {
  if (requestedAutomation(place) !== id) return
  if (place.kind === 'hostedServer')
    place.account.store.getState().openDialog({ kind: 'server_settings', server: place.server })
  else place.app.p2p.openDialog({ kind: 'server_settings', room: place.room })
}
