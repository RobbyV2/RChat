// The P2P core (`crates/p2p`), in its own module (`crates/p2p-wasm`) that a device loads when
// an account first uses P2P. It has no JavaScript build: a device that cannot run WebAssembly
// has no P2P.
import { probeWasm, unavailable } from '../capabilities'
import { rulesBase } from '../perms_load'
import { appModule } from '../api/assets'
import { getBasePath } from '../basePath'
import { anything, parseJson } from '../schema'

export const P2P_MODULE = 'rchat_p2p_wasm'
export const NO_P2P = unavailable('P2P needs WebAssembly, which is turned off here.')

// The public signatures come from wasm-bindgen. A type-only import keeps the module lazy.
export type P2pModule = typeof import('./bindings')
export type {
  ChainRead,
  Claims,
  FrameCipher,
  Reassembler,
  HsInitiator,
  HsResponder,
  SessionCore,
  NodeDialer as NodeDialerCore,
  OfferGate as OfferGateCore,
  SyncLink as SyncLinkCore,
  GossipOverlay as GossipOverlayCore,
  HaveFilter as HaveFilterRead,
  IdSet as IdSetCore,
  Reconciler as ReconcilerCore,
  Presence as PresenceCore,
  AclRooms as AclRoomsCore,
  SealPolicy,
  HistoryWalk,
  PurgeRule,
  SearchScan,
  SearchCandidates,
  EvictionScan,
  ServerQueue,
  CheckpointFetch,
  ServerSeals,
  CallAdmission,
  DirectCall,
  VoiceCapacity,
  VoiceBudget,
  VoiceSeats,
  ServerGuests,
  ServerNotices,
  ServerTimers,
  ServerInvites,
  ServerLinks,
  ServerTransferMarks,
  ServerEffects,
  ServerReplay,
  ServerBanDeadlines,
  BulkPipe as BulkPipeCore,
  FileMetadata as FileMetadataCore,
  FileBlocks as FileBlocksCore,
  PictureGate as PictureGateCore,
  MoveFrame as MoveFrameCore,
  MoveFile as MoveFileCore,
  MoveDump as MoveDumpCore,
  HostedServe as HostedServeCore,
  HostedUpload as HostedUploadCore,
  HostedDownload as HostedDownloadCore,
} from './bindings'

// A service can queue blocks but cannot open, rekey or destroy the pipe.
export type BulkServiceCore = Pick<
  import('./bindings').BulkPipe,
  | 'enqueue'
  | 'begin'
  | 'active'
  | 'release'
  | 'revoke'
  | 'cancel'
  | 'control'
  | 'beginControl'
  | 'endControl'
  | 'excessive'
  | 'strike'
  | 'granted'
  | 'recent'
>

type Built = P2pModule & {
  default: (init: { module_or_path: string | WebAssembly.Module }) => Promise<unknown>
}

// Pages compile the core once. Each worker instantiates it in its own realm,
// without sharing linear memory, keys or state. File-based hosts load by URL.
let compiled: { base: string; module: WebAssembly.Module } | null = null
const sent = new WeakSet<object>()
export function postWithCore(
  worker: { postMessage(m: unknown, transfer?: Transferable[]): void },
  request: { base: string } & Record<string, unknown>,
  transfer: Transferable[] = []
) {
  if (compiled?.base === request.base && !sent.has(worker)) {
    try {
      worker.postMessage({ ...request, compiled: compiled.module }, transfer)
      sent.add(worker)
      return
    } catch (e) {
      if (!(e instanceof DOMException && e.name === 'DataCloneError')) throw e
      // The browser can't clone modules. The worker can still load from its URL.
      sent.add(worker)
    }
  }
  worker.postMessage(request, transfer)
}

export const p2pModule =
  (from: string, wasm = probeWasm, shared?: WebAssembly.Module) =>
  async (): Promise<P2pModule> => {
    if (!wasm()) throw new Error(NO_P2P)
    const path = from + '/' + P2P_MODULE
    const [built, module] = await Promise.all([
      import(/* webpackIgnore: true */ /* turbopackIgnore: true */ path + '.js') as Promise<Built>,
      shared ??
        (from === getBasePath() + '/wasm'
          ? appModule('/wasm/' + P2P_MODULE + '_bg.wasm')
          : undefined),
    ])
    await built.default({ module_or_path: module ?? path + '_bg.wasm' })
    if (module) compiled = { base: from, module }
    return built
  }

let mod: P2pModule | null = null
let loading: Promise<void> | null = null

// Resolves once the core is loaded. A failed load rejects, and a later call tries again.
export const ready = (load: () => Promise<P2pModule> = p2pModule(rulesBase())): Promise<void> =>
  (loading ??= load().then(
    loadedModule => {
      mod = loadedModule
    },
    (e: unknown) => {
      loading = null
      throw e
    }
  ))

export const loaded = () => mod !== null

export const unload = () => {
  compiled = null
  mod = null
  loading = null
}

// The loaded module. Everything of the core needs it loaded first.
export const core = (): P2pModule => {
  if (!mod) throw new Error(NO_P2P)
  return mod
}

// A JSON answer of the module: what its serializer wrote for the type the caller names.
export const answer = <T>(text: string): T => {
  const read = parseJson(text, anything)
  if (!read.ok) throw new Error('The P2P module answered something that is not JSON.')
  return read.value as T
}
