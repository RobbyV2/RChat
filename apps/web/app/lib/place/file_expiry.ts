import { ask, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { limitsOf } from '../instance_limits'
import type { P2pApp } from '../p2p/app/runtime'
import { P } from '../p2p/state'
import {
  keptSpace,
  ownerKept,
  serverLifetime,
  serverPatch,
  type Extended,
  type KeptSpace,
  type OwnerKept,
  type UploadExpiry,
  type UploadExpiryState,
} from '../upload_expiry'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'
import { ops } from '../api/gen'

// What a place says about how long it keeps files, apart from the saved choice.
export interface FileExpiryFacts {
  // Whether you may change the choice.
  editable: boolean
  // The time the place falls back to, in seconds; null where a place has no such time and files
  // stay until removed unless it chooses one.
  base: number | null
  // The longest the place may keep a file, in days; 0 for no limit.
  cap: number
  // Whether the choice holds for files already posted too, or only for new ones.
  covers: 'all' | 'new'
  lead: string
  // Changes when someone else saved another choice.
  rev: number
}

// The saved choice, with what the place reports about the files it keeps longer.
export interface FileExpiryState {
  choice: UploadExpiry
  // Seconds a file stays under the choice with the place's cap (days) and fallback time; null
  // until removed.
  lifetime: (cap: number, base: number) => number | null
  kept: KeptSpace | null
  owner: OwnerKept | null
  extended: Extended | null
}

export interface PlaceFileExpiry {
  facts: Live<FileExpiryFacts>
  load: () => Promise<FileExpiryState>
  save: (choice: UploadExpiry) => Promise<FileExpiryState>
}

const hosted = (account: AccountSession, server: string): PlaceFileExpiry => {
  const { store } = account
  const facts = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [
          limitsOf(s.instance).media_retention_secs,
          s.settings.upload_expiry_max_days ?? 0,
        ] as const
      },
      ([base, cap]): FileExpiryFacts => ({
        editable: true,
        base,
        cap,
        covers: 'new',
        lead: 'How long files uploaded here stay. Direct messages always use the default.',
        rev: 0,
      })
    )
  const state = (saved: UploadExpiryState): FileExpiryState => ({
    choice: saved.upload_expiry,
    lifetime: (cap, base) => serverLifetime(saved, cap, base),
    kept: keptSpace(saved.kept),
    owner: ownerKept(saved.owner_kept),
    extended: saved.extended,
  })
  return {
    facts: {
      get: facts(false),
      initial: facts(true),
      subscribe: changed => store.subscribe(changed),
    },
    load: async () =>
      state(await sendTo(account, ask.call(ops.get_upload_expiry, { path: { name: server } }))),
    save: async choice => {
      const saved = await sendTo(
        account,
        ask.call(ops.set_upload_expiry, { path: { name: server }, body: choice })
      )
      store.setState(st => {
        const detail = st.servers[server]
        return detail
          ? { servers: { ...st.servers, [server]: { ...detail, ...serverPatch(saved) } } }
          : {}
      })
      return state(saved)
    },
  }
}

const NEVER: UploadExpiry = { mode: 'never', seconds: null }

// A room's stored time as the shared choice reads it.
export const roomChoice = (keep: number): UploadExpiry =>
  keep > 0 ? { mode: 'custom', seconds: keep } : NEVER

const roomState = (keep: number): FileExpiryState => ({
  choice: roomChoice(keep),
  lifetime: () => (keep > 0 ? keep : null),
  kept: null,
  owner: null,
  extended: null,
})

const peer = (app: P2pApp, room: string): PlaceFileExpiry => {
  const { useP2p, p2pServer } = app
  const facts = (initial: boolean) =>
    built(
      () => {
        const v = (initial ? useP2p.getInitialState() : useP2p.getState()).servers[room]
        return [
          !!v && v.me === 'join' && !v.readOnly && (v.perms & P.ManageServer) !== 0,
          v?.fileKeep ?? 0,
        ] as const
      },
      ([editable, keep]): FileExpiryFacts => ({
        editable,
        base: null,
        cap: 0,
        covers: 'all',
        lead: "How long files posted here stay on members' devices, counted from when each was posted. Direct messages keep their files.",
        rev: keep,
      })
    )
  const keep = () => useP2p.getState().servers[room]?.fileKeep ?? 0
  return {
    facts: {
      get: facts(false),
      initial: facts(true),
      subscribe: changed => useP2p.subscribe(changed),
    },
    load: async () => roomState(keep()),
    save: async choice => {
      const next = choice.mode === 'custom' ? (choice.seconds ?? 0) : 0
      const refused = await p2pServer.setFileKeep(room, next)
      if (refused !== null) throw new Error(refused)
      return roomState(next)
    },
  }
}

// How long a server or a room keeps the files posted in it.
export const fileExpiry = defineFeature<PlaceFileExpiry>('fileExpiry', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
