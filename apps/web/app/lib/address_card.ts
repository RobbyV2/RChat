import { networkRules, type CardReader } from './network_rules'
import { time } from './platform/time'
import { bool, jsonOr, obj, str } from './schema'

const result = obj({
  primary: str({ min: 1 }),
  instance: str({ min: 1 }),
  signer: str({ min: 1 }),
  sequence: str({ min: 1 }),
  release: str(),
  client: str({ min: 1 }),
  selfBuilt: bool,
})

export type { CardReader } from './network_rules'

// The caller supplies a CID obtained independently of this file. The shared
// verifier has no network access. Its result cannot open a site or sign in.
export async function readAnchor(cid: string, file: Blob, check?: CardReader) {
  const expected = cid.trim()
  if (!/^bafkrei[a-z2-7]{52}$/.test(expected)) throw new Error('Enter the raw CID of the anchor.')
  if (!file.size || file.size > 65536) throw new Error('Choose an address card up to 64 KiB.')
  const verify = check ?? (await networkRules())?.address_anchor
  if (!verify) throw new Error('This build cannot check address cards.')
  const bytes = new Uint8Array(await file.arrayBuffer())
  if (bytes.length !== file.size) throw new Error('Could not read the whole card.')
  const raw = verify(expected, bytes, Math.floor(time().now() / 1000))
  const parsed = jsonOr(raw ?? null, result, null)
  if (!parsed) throw new Error('The card is invalid, expired or does not match the expected CID.')
  return parsed
}
