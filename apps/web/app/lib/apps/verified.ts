import { ready } from '../crypto/load'
import { keyOk, verifyUnder } from '../crypto/sig'
import { described, SUITE } from '../crypto/suite'
import { bytesOf } from '../p2p/canonical'
import type { HostChoice } from '../packages/decision'
import { digestHex, type PackageSigner } from '../packages/signature'
import { invalidLine, Refused, unavailable } from '../refusal'
import type { AppDefinition } from './installed'

const invalid = () =>
  new Refused(invalidLine('signature', 'The template signature could not be verified.'))

// Apps sign the exact manifest with the suite-prefixed author key. The plugin
// and repository envelopes use separate signing domains and cannot attest to
// an app. Only call this after checking the canonical manifest and all files.
export async function verifyAppSignature(
  encoded: string,
  manifest: Uint8Array,
  signature: Uint8Array
): Promise<PackageSigner> {
  if (
    !encoded ||
    encoded.length > 4096 ||
    signature[0] !== SUITE.h1 ||
    signature.length > 8192 ||
    manifest.length > 16 * 1024
  )
    throw invalid()
  const bytes = manifest.slice()
  const sig = signature.slice()
  try {
    await ready()
    const suite = described().suites.find(s => s.id === SUITE.h1)
    const key = suite && bytesOf(encoded, 1 + suite.verifyingKey)
    if (
      !suite ||
      !key ||
      key[0] !== SUITE.h1 ||
      sig.length !== suite.signature + 1 ||
      !keyOk(key) ||
      !verifyUnder(SUITE.h1, key, bytes, sig).ok
    )
      throw invalid()
    return Object.freeze({ key: encoded, fingerprint: digestHex(key) })
  } catch (e) {
    if (e instanceof Refused) throw e
    throw new Refused(unavailable('crypto', 'Signature checks are unavailable on this device.'))
  }
}

export interface PublisherQuestion extends HostChoice {
  readonly app: string
  readonly version: string
  readonly name: string
  readonly author: string
  readonly fingerprint: string
  readonly manifestHash: string
}

export interface TemplateAdmission {
  readonly session: AbortSignal
  readonly place: string | number
  readonly signal: AbortSignal
  current(): boolean
  present(question: PublisherQuestion): void
  // A host with an existing publisher policy can supply it read-only.
  pinned?(app: string): string | null
  blocked?(key: string): boolean
}

export interface TemplateSelection {
  readonly id: string
  readonly name: string
  readonly version: string
  readonly author: string
  readonly fingerprint: string | null
  readonly collections: number
  readonly pages: number
  draft(): AppDefinition
}
