import { readAnchor } from './address_card'
import { ensPrimary, httpsAnchor, type AnchorRequest } from './api/ens_anchor'
import type { EnsRecord } from './api/gen'
import { readStart } from './api/read_start'
import { isDocument, parseDocument } from './api/representation'
import { ask, asked, ops } from './asks'
import type { Book } from './client/book'
import { allowsAccountOrigin } from './client/hosted_policy'
import { isClientHost, normalizeOrigin } from './instances'
import { networkRules } from './network_rules'
import type { InstanceInfo } from './types'

export const ENS_CARD = 'io.github.robbyv2.rchat.card'
const RECORD_LIMIT = 2048

// Also catch URL spellings that ordinary instance discovery would turn into
// a DNS request. Only the narrower spelling below can label a manual check.
export function ensAddress(raw: string) {
  const origin = normalizeOrigin(raw)
  return /\.eth\.*$/i.test(origin ? new URL(origin).hostname : raw.trim())
}

// The form and local Helios adapter accept this ASCII subset. URL/IDNA mappings
// cannot stand in for ENSIP-15 normalization or proof of a name record.
export function ensName(input: string) {
  const raw = input.trim()
  if (raw.length > 128 || !/^[a-zA-Z0-9.-]+$/.test(raw)) return null
  const name = raw.toLowerCase()
  return name.endsWith('.eth') &&
    name
      .split('.')
      .every(
        label => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(label) && label.slice(2, 4) !== '--'
      )
    ? name
    : null
}

// Lowercase base32 CIDv1, raw codec, SHA-256. The seventh digit has two
// fixed high bits from the digest length and the last has two zero pad bits.
export const ensCardCid = (record: string) =>
  /^ipfs:\/\/(bafkrei[a-h][a-z2-7]{50}[aeimquy4])$/.exec(record)?.[1] ?? null

// Only carry a record into the manual flow. Even a valid response to the
// exact request has no say in which HTTPS site the device contacts.
export function operatorRecord(wanted: string, reply: EnsRecord) {
  if (
    ensName(wanted) !== wanted ||
    reply.name !== wanted ||
    reply.source !== 'operator_rpc' ||
    !Number.isSafeInteger(reply.block) ||
    reply.block <= 0 ||
    typeof reply.card !== 'string' ||
    !ensCardCid(reply.card)
  )
    return null
  return { name: wanted, block: reply.block, card: reply.card }
}

// A lookup is a deliberate disclosure. Send it once through the existing
// admin session, without following redirects or replaying a failed GET.
export function operatorLookup(name: string) {
  if (ensName(name) !== name) throw new Error('Invalid ENS name.')
  const operation = ops.admin_resolve_ens
  const path = operation.path.replace('{name}', encodeURIComponent(name))
  return asked(
    ask.sendOperation(operation, path, undefined, {
      cookies: 'omit',
      redirect: 'error',
      cache: 'no-store',
      referrerPolicy: 'no-referrer',
      retry: false,
      timeoutMs: 20_000,
    }),
    async response => {
      if (
        response.status !== 200 ||
        response.redirected ||
        !isDocument(response) ||
        !response.body ||
        !operation.ok
      ) {
        void response.body?.cancel().catch(() => {})
        if (response.status === 404) throw new Error('No ENS card record available.')
        if (response.status === 503)
          throw new Error('Check ENS_HELIOS_RPC and the local node’s sync status.')
        throw new Error('The ENS lookup failed.')
      }
      const { bytes, cut } = await readStart(response.body, RECORD_LIMIT)
      if (cut) return null
      const reply = parseDocument(response, bytes, RECORD_LIMIT, operation.ok)
      return reply && operatorRecord(name, reply)
    }
  )
}

// The record is supplied separately. The only evidence this device obtains
// is the exact matching anchor served over TLS by the primary the user chose.
// No information here authorizes a name pin or selection of a route.
export async function checkEnsContact(
  input: string,
  record: string,
  origin: string,
  signal: AbortSignal,
  request?: AnchorRequest
) {
  const name = ensName(input)
  const cid = ensCardCid(record)
  if (!name) throw new Error('Enter an ASCII ENS name such as chat.eth.')
  if (!cid) throw new Error('Enter the exact ipfs:// value of the ENS card record.')
  if (!ensPrimary(origin) || isClientHost(origin))
    throw new Error(
      'Enter the primary HTTPS address without a path, such as https://chat.example.com.'
    )
  signal.throwIfAborted()
  if (!allowsAccountOrigin(origin)) throw new Error('This app cannot connect to that instance.')
  const verify = (await networkRules().catch(() => null))?.address_anchor
  if (!verify) throw new Error('This device cannot verify signed address cards.')
  signal.throwIfAborted()
  if (!allowsAccountOrigin(origin)) throw new Error('This app cannot connect to that instance.')
  const file = await httpsAnchor(origin, signal, request)
  const check = () => readAnchor(cid, file, verify)
  const card = await check()
  signal.throwIfAborted()
  if (card.primary !== origin) throw new Error('The signed card names a different primary address.')
  return { name, origin, instance: card.instance, signer: card.signer, check } as const
}

export type EnsContact = Awaited<ReturnType<typeof checkEnsContact>>

// Ordinary discovery still enforces compatibility and same-site endpoints.
// Do not let a conflicting identity reach settings, stored accounts or sign-in.
export function requireEnsTarget(
  contact: EnsContact,
  origin: string,
  info: Pick<InstanceInfo, 'id' | 'public_url' | 'api_url' | 'ws_url' | 'jwks_uri'>,
  book: Book
) {
  if (
    origin !== contact.origin ||
    info.id !== contact.instance ||
    info.public_url !== origin ||
    info.api_url !== origin + '/api' ||
    info.ws_url !== origin.replace('https:', 'wss:') + '/api/ws' ||
    info.jwks_uri !== origin + '/.well-known/jwks.json' ||
    book.instances.some(i => i.origin === origin && i.id !== info.id)
  )
    throw new Error('The instance does not match the signed address card or your saved identity.')
}
