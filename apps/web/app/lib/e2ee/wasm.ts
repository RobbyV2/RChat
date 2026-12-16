// The end-to-end encryption protocol (`crates/e2ee`), in its own module (`crates/e2ee-wasm`)
// that a device loads when it first needs it. It has no JavaScript build: a device that cannot
// run WebAssembly has no encryption.
import { probeWasm } from '../capabilities'
import { rulesBase } from '../perms_load'

export const E2EE_MODULE = 'rchat_e2ee_wasm'
export const NO_E2EE = 'Encryption unavailable on this device'

// A commit a device made, and what goes to the delivery service with it. `staged` is JSON.
export interface MlsCommit {
  readonly commit: Uint8Array
  readonly groupInfo: Uint8Array
  readonly welcome: Uint8Array | undefined
  readonly staged: string
  free(): void
}

// One device's MLS engine. Group ids are 16 bytes. Compound answers are JSON, with the bytes
// inside them as lowercase hex. A step the protocol refuses throws.
export interface MlsDevice {
  signerSecret(): Uint8Array
  signaturePub(): Uint8Array
  sign(msg: Uint8Array): Uint8Array
  keyPackage(lastResort: boolean, now: number, days: number): Uint8Array
  exportPackages(): Uint8Array
  importPackages(blob: Uint8Array): void
  createGroup(
    gid: Uint8Array,
    ext: Uint8Array,
    dsPub: Uint8Array
  ): { readonly groupInfo: Uint8Array; readonly tree: Uint8Array; free(): void }
  joinWelcome(welcome: Uint8Array, tree: Uint8Array): string
  externalJoin(groupInfo: Uint8Array, tree: Uint8Array): MlsCommit
  stage(gid: Uint8Array, msg: Uint8Array): string
  merge(gid: Uint8Array): string
  discard(gid: Uint8Array): void
  commitRefs(gid: Uint8Array, refsJson: string, path: boolean): MlsCommit
  selfUpdate(gid: Uint8Array, refsJson: string): MlsCommit
  confirm(gid: Uint8Array): string
  exports(gid: Uint8Array): string
  epoch(gid: Uint8Array): number | undefined
  ownLeaf(gid: Uint8Array): number | undefined
  members(gid: Uint8Array): string
  binding(gid: Uint8Array): string
  pending(gid: Uint8Array): string
  exportGroup(gid: Uint8Array): Uint8Array
  importGroup(blob: Uint8Array): Uint8Array
  forget(gid: Uint8Array): void
  free(): void
}

// One account's encryption device: every call names a method with its arguments as JSON, bytes
// tagged {"$bytes": "<base64url>"}, and answers JSON the same way.
export interface E2eeDevice {
  call(method: string, args: string): Promise<string>
  free(): void
}

export interface E2eeWasm {
  E2eeDevice: {
    start(
      store: unknown,
      vault: unknown,
      net: unknown,
      clock: unknown,
      session: boolean
    ): Promise<E2eeDevice>
  }
  default: (init: { module_or_path: string }) => Promise<unknown>
  e2ee_version: () => string
  MlsDevice: new (username: string, deviceId: string, signer?: Uint8Array) => MlsDevice
  approveInfo(username: string, deviceId: string, signaturePub: Uint8Array): Uint8Array
  // `{env, frank}` as JSON, or nothing when the content does not fit an envelope.
  sealContent(
    device: MlsDevice,
    root: Uint8Array,
    fields: string,
    inner: Uint8Array,
    pad: string,
    nonce: Uint8Array
  ): string | undefined
  // `{ok, reason?, raw?, sig?, aad?}` as JSON, the bytes as hex.
  openContent(
    root: Uint8Array,
    env: string,
    fields: string,
    frank: string,
    signerPub: Uint8Array,
    username: string,
    device: string
  ): string
  backupHeaderInfo(username: string, version: number): Uint8Array
  backupItemKey(
    itemsKey: Uint8Array,
    username: string,
    kind: string,
    item: string,
    version: number
  ): Uint8Array
  sealBackupItem(key: Uint8Array, plain: Uint8Array, nonce: Uint8Array): Uint8Array
  openBackupItem(key: Uint8Array, sealed: Uint8Array): Uint8Array | undefined
}

// The built module under `from`, started.
export const e2eeModule =
  (from: string, wasm = probeWasm) =>
  async (): Promise<E2eeWasm> => {
    if (!wasm()) throw new Error(NO_E2EE)
    const path = `${from}/${E2EE_MODULE}`
    const built = (await import(
      /* webpackIgnore: true */ /* turbopackIgnore: true */ `${path}.js`
    )) as E2eeWasm
    await built.default({ module_or_path: `${path}_bg.wasm` })
    return built
  }

let loading: Promise<E2eeWasm> | null = null

// The module, loaded once. A failed load rejects, and a later call tries again.
export const loadE2ee = (
  load: () => Promise<E2eeWasm> = e2eeModule(rulesBase())
): Promise<E2eeWasm> =>
  (loading ??= load().catch((e: unknown) => {
    loading = null
    throw e
  }))

export const unloadE2ee = () => {
  loading = null
}
