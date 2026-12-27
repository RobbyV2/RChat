// The page's handle on the device's MLS engine. Every method runs in the worker of the tab that
// owns the device (owner_tab.ts); the page never loads the encryption module.
import { ready as cryptoReady } from '../crypto/load'
import { cliWeb } from '../platform/web_storage'
import { rulesBase } from '../perms_load'
import type { Engine } from './engine'
import {
  ownerFor,
  webOwnerEnv,
  type Owner,
  type OwnerEnv,
  type PageHandler,
  type PortLike,
} from './owner_tab'

export type {
  Ask,
  ItemDown,
  ItemUpload,
  Restored,
  Uploaded,
  DeviceInfo,
  Joined,
  Received,
  Scanned,
  Signed,
  MemberLeaf,
  OwnCommit,
  StageOut,
  StagedCommit,
} from './engine'

// The engine's calls as the page makes them: each runs in the worker of the tab that owns the
// device. `start` runs as the owner's first call; `close` lets the owner go.
type Calls = { [K in Exclude<keyof Engine, 'start' | 'close'>]: Engine[K] }

const CALLS = [
  'device',
  'newDevice',
  'older',
  'retire',
  'unlock',
  'sign',
  'keyPackages',
  'forget',
  'reset',
  'groups',
  'create',
  'keep',
  'stage',
  'merge',
  'discard',
  'commit',
  'confirm',
  'joinWelcome',
  'externalJoin',
  'members',
  'binding',
  'noteSeen',
  'drop',
  'identity',
  'marks',
  'noteMarks',
  'trust',
  'putTrust',
  'trustSee',
  'trustEdit',
  'setUp',
  'readQr',
  'askQr',
  'checkScan',
  'approveByQr',
  'receiveApproval',
  'revokeOther',
  'makeNewKey',
  'setApprovedOnly',
  'ownDevices',
  'certified',
  'syncStart',
  'syncSite',
  'syncStop',
  'onHandshake',
  'onCommitRequest',
  'onCreateRequest',
  'onWelcome',
  'onKeyPackagesLow',
  'directoryChanged',
  'catchUp',
  'upkeep',
  'rotateNow',
  'sealContent',
  'openContent',
  'sweepWindows',
  'newIdentity',
  'certifyApplication',
  'certifySelf',
  'certifyHeld',
  'rotateTo',
  'signAccount',
  'newLetterKey',
  'signLetterKey',
  'openLetter',
  'keepIdentity',
  'dropIdentity',
  'signRevoke',
  'ask',
  'sealApproval',
  'openApproval',
  'backup',
  'sealBackup',
  'openHeader',
  'keepBackup',
  'dropBackup',
  'backupItems',
  'backupDone',
  'restoreItems',
  'sealKeys',
  'openKeys',
  'forgetBefore',
  'callWatch',
  'callState',
  'callKeys',
] as const satisfies readonly (keyof Calls)[]

type Listed = (typeof CALLS)[number]
const listed: Record<Exclude<keyof Calls, Listed>, never> = {}
void listed

export interface Mls extends Calls {
  isOwner(): boolean
  close(): void
}

// The scope an account's encryption state lives under on this browser profile: its instance
// and its username.
export const scopeOf = (origin: string, username: string) => `${origin}|${username}`

// The worker that runs the engine: the app's one worker script, which serves `{e2ee}` requests.
export const mlsWorker = (): PortLike => {
  const w = new Worker(new URL('../p2p/p2p.worker.ts', import.meta.url), { type: 'module' })
  return {
    postMessage: m => w.postMessage(m),
    get onmessage() {
      return w.onmessage as PortLike['onmessage']
    },
    set onmessage(fn) {
      w.onmessage = fn as typeof w.onmessage
    },
    close: () => w.terminate(),
  }
}

const handle = (owner: Owner): Mls =>
  Object.assign(
    Object.fromEntries(
      CALLS.map(name => [name, (...args: unknown[]) => owner.call(name, args)])
    ) as unknown as Calls,
    { isOwner: () => owner.isOwner(), close: () => owner.close() }
  )

// The engine of the account `scope` (its instance and username) on this browser profile. Its
// worker opens the storage first, wiping a shared computer's keys when `session` is false; when
// this tab runs the worker, `page` makes the requests the device asks for and takes its news.
export const mls = async (
  scope: string,
  session: boolean,
  page?: PageHandler,
  env: (init: OwnerEnv['init']) => OwnerEnv = init => webOwnerEnv(mlsWorker, init, page)
): Promise<Mls> => {
  // A dedicated worker has its own IndexedDB global and cannot use the
  // page's sealed storage. Never enroll a device in a later listener's store.
  if (cliWeb()) throw new Error('Encrypted device storage is unavailable in rchat-cli web.')
  // The page hashes and derives for the engine's envelopes, so it holds the crypto module too.
  await cryptoReady()
  return handle(
    await ownerFor(scope, env({ method: 'start', args: [scope, session, rulesBase()] }))
  )
}
