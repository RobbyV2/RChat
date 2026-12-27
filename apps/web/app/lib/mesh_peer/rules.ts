import { networkRules, type MeshRules } from '../network_rules'
import { arr, int, obj, parseJson, str } from '../schema'
import { toHex } from '../bytes'

export interface MeshReader {
  id(): Uint8Array
  topic(): string
  seal_reserved(
    text: string,
    counter: number,
    previous: number,
    now: number,
    interval: number,
    consent: boolean,
    licensed: boolean
  ): Uint8Array | undefined
  open_text(frame: Uint8Array, now: number): string | undefined
  free(): void
}

export interface PeerRules extends MeshRules {
  mesh_peer_key(
    salt: Uint8Array,
    key: Uint8Array,
    scope: string,
    day: number
  ): MeshReader | undefined
  mesh_peer_day(now: number): number | undefined
}

export async function peerRules(): Promise<PeerRules> {
  const api: Partial<PeerRules> | null = await networkRules()
  if (!api?.mesh_peer_key || !api.mesh_peer_day || !api.mesh_rate_secs || !api.mesh_text_budget)
    throw new Error('Mesh needs an updated network module.')
  return api as PeerRules
}

const opened = obj({
  text: str({ min: 1, max: 4000 }),
  counter: int({ min: 0, max: 0xffffffff }),
  minute: int({ min: 0, max: 0xffffff }),
  hash: arr(int({ min: 0, max: 255 }), { max: 16 }),
})

export function openText(reader: MeshReader, frame: Uint8Array, now: number) {
  const raw = reader.open_text(frame, now)
  if (!raw) return null
  const parsed = parseJson(raw, opened)
  if (!parsed.ok || parsed.value.hash.length !== 16) return null
  const { text, counter, minute, hash } = parsed.value
  return { text, counter, minute, hash: toHex(Uint8Array.from(hash)), key: toHex(reader.id()) }
}
