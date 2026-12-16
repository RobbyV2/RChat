// The encryption module's seal and open in the shape tests call them, with the leaf's signing
// seed in place of a device, and envelope bytes made from a header.
import { cat, hex, opaque, u32, u64, u8, unhex } from '../../e2ee/bytes'
import { openEnvelope, sealEnvelope } from '../../e2ee/engine'
import type { AadFields, Header, Inner } from '../../e2ee/envelope'
import type { Pad } from '../../e2ee/notices'
import type { MlsDevice } from '../../e2ee/wasm'
import { e2eeWasm } from './e2ee'

export const wasm = await e2eeWasm()

const devices = new Map<string, MlsDevice>()

// A device whose leaf signs with the key of `seed`.
export const leafOf = (seed: Uint8Array): MlsDevice => {
  const have = devices.get(hex(seed))
  if (have) return have
  const made = new wasm.MlsDevice('alice', '0a'.repeat(16), seed)
  devices.set(hex(seed), made)
  return made
}

export const seal = async (o: {
  root: Uint8Array
  f: AadFields
  inner: Inner
  seed: Uint8Array
  pad: Pad
  random?: (n: number) => Uint8Array
}) => sealEnvelope(wasm, leafOf(o.seed), o.root, o.f, o.inner, o.pad, o.random?.(12))

export const open = async (o: {
  root: Uint8Array
  env: string
  f: AadFields
  frank: string
  signer: { pub: Uint8Array; username: string; device: string }
}) => openEnvelope(wasm, o.root, o.env, o.f, o.frank, o.signer)

export const encodeEnvelope = (h: Header) =>
  cat(
    u8(1),
    opaque(unhex(h.group) ?? new Uint8Array()),
    u64(h.epoch),
    u32(h.leaf),
    u32(h.timer),
    u32(h.window),
    h.nonce,
    opaque(h.ciphertext)
  )
