import { BinaryWriter, WireType } from '@bufbuild/protobuf/wire'
import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { renderToStaticMarkup } from 'react-dom/server'
import { AddInstanceFlow } from '../../components/add_instance'
import { EnsLookup } from '../../components/admin/ens_lookup'
import { CardDetails } from '../../components/admin/infrastructure_networks'
import { afterProbe } from '../add_instance'
import { ensPrimary, httpsAnchor, type AnchorRequest } from '../api/ens_anchor'
import { toBase64Url } from '../bytes'
import { sha256 } from '../crypto/hash'
import { decapsulator } from '../crypto/kem'
import { signer } from '../crypto/sig'
import { SUITE } from '../crypto/suite'
import {
  checkEnsContact,
  ensAddress,
  ensCardCid,
  ensName,
  operatorRecord,
  requireEnsTarget,
} from '../ens_contact'
import { base32Encode } from '../identity/totp_display'
import { resolveInstance } from '../instances'
import { NETWORK_MODULE } from '../network_rules'
import { capabilities, setCapabilities } from '../platform'
import { own } from './helpers/fixture'
import { built } from './helpers/perms'
import { testClock } from './helpers/test_clock'

// Initialize the same local module networkRules() loads, without a web server.
const network = (await import(built(NETWORK_MODULE + '.js'))) as {
  initSync: (init: { module: Uint8Array }) => unknown
}
network.initSync({ module: readFileSync(built(NETWORK_MODULE + '_bg.wasm')) })

const now = 1_800_000_000
const primary = 'https://chat.example.org:8443'
const info = {
  id: 'instance-a',
  public_url: primary,
  api_url: primary + '/api',
  ws_url: 'wss://chat.example.org:8443/api/ws',
  jwks_uri: primary + '/.well-known/jwks.json',
}
const mime = 'application/vnd.rchat.card'
const reply = (bytes: Uint8Array) =>
  new Response(new Uint8Array(bytes), { headers: { 'Content-Type': mime } })
const signal = () => new AbortController().signal
const utf8 = new TextEncoder()
const cid = (bytes: Uint8Array) =>
  'b' + base32Encode(Uint8Array.of(1, 0x55, 0x12, 32, ...sha256(bytes))).toLowerCase()

// rchat.net.v1.AddressCard, signed by the existing hybrid crypto module.
// The card has an unrelated route which must never drive a request.
function fixture(origin = primary, anchor = true) {
  const key = signer(SUITE.h1, new Uint8Array(32).fill(5))
  const delivery = decapsulator(SUITE.h1, new Uint8Array(32).fill(7))
  try {
    const pub = toBase64Url(key.publicKey())
    const kid = toBase64Url(sha256(utf8.encode(JSON.stringify({ kty: 'RC-H1', pub }))))
    const { LengthDelimited: bytes, Varint: num } = WireType
    const route = new BinaryWriter()
    route.tag(1, num).uint32(1)
    route.tag(2, bytes).string('https://other.example.org')
    route.tag(4, num).uint32(1)
    const jwk = new BinaryWriter()
    jwk.tag(1, bytes).string('RC-H1')
    jwk.tag(4, bytes).string(pub)
    const body = new BinaryWriter()
    body.tag(1, num).uint32(1)
    body.tag(2, bytes).string(info.id)
    body.tag(3, bytes).string(origin)
    body.tag(4, num).uint64(3)
    body.tag(5, num).int64(now)
    body.tag(6, num).int64(now + 3600)
    body.tag(7, num).bool(anchor)
    body.tag(8, bytes).bytes(route.finish())
    body.tag(9, bytes).bytes(jwk.finish())
    body.tag(11, bytes).string(cid(utf8.encode('web')))
    body.tag(12, bytes).string('0.9.9')
    body.tag(14, bytes).bytes(delivery.publicKey())
    const raw = body.finish()
    const signature = key.sign(Uint8Array.of(...utf8.encode('rchat-card1\0'), ...raw))
    const signed = new BinaryWriter()
    signed.tag(1, bytes).bytes(raw)
    signed.tag(2, bytes).string(kid)
    signed.tag(3, bytes).bytes(signature)
    const card = signed.finish()
    return { card, kid, record: 'ipfs://' + cid(card) }
  } finally {
    key.free()
    delivery.free()
  }
}

test('ENS entry blocks DNS fallback even for URL spellings and unsupported names', () => {
  expect(ensName(' Room.Chat-2.ETH ')).toBe('room.chat-2.eth')
  for (const raw of [
    'https://chat.eth/path',
    'chat.ETH:443',
    'chat.eth.',
    'chat。eth',
    'chat.%65th',
    'chät.eth',
    'xn--test.eth',
    'ab--cd.eth',
    'chat..eth',
    'a'.repeat(64) + '.eth',
  ]) {
    expect(ensAddress(raw)).toBe(true)
    expect(ensName(raw)).toBeNull()
  }
  expect(ensAddress('chat.eth.example.com')).toBe(false)
  expect(ensAddress('https://chat.example.com/file.eth')).toBe(false)
  const render = (initialOrigin: string, linkTarget = false) =>
    renderToStaticMarkup(
      <AddInstanceFlow initialOrigin={initialOrigin} linkTarget={linkTarget} onDone={() => {}} />
    )
  const page = render('chat.eth')
  expect(page).toContain('cannot verify ENS')
  expect(page).toContain('io.github.robbyv2.rchat.card')
  expect(page).toContain('Check signed card')
  expect(page).not.toContain('Continue with HTTPS')
  expect(page).not.toContain('Look up ENS card')
  expect(page).not.toContain('type="submit"')
  expect(render('chat.eth', true)).not.toContain('Check signed card')
  expect(render(primary)).toContain('type="submit"')
})

test('the operator control is inert and only an unexpired signed anchor offers ENS record values', () => {
  testClock(now * 1000)
  const page = renderToStaticMarkup(<EnsLookup />)
  expect(page).toContain('Look up ENS card')
  expect(page).toContain('This device cannot verify the lookup')
  expect(page).not.toContain('Use record for HTTPS check')
  expect(page).not.toContain('href=')
  const { record, kid } = fixture()
  const details = (anchor: boolean, expires: number) =>
    renderToStaticMarkup(
      <CardDetails
        card={{
          anchor,
          expires,
          cid: record.slice(7),
          kid,
          seq: 3,
          issued: now,
          client_cid: cid(utf8.encode('web')),
          self_built: true,
        }}
      />
    )
  const current = details(true, now + 3600)
  expect(current).toContain('io.github.robbyv2.rchat.card')
  expect(current).toContain(record)
  expect(current).toContain('Copy ENS card record')
  expect(details(false, now + 3600)).not.toContain(record)
  expect(details(true, now)).not.toContain(record)
})

test('the operator answer is bound to the requested name and cannot supply a destination or a key', async () => {
  testClock(now * 1000)
  const { record, card, kid } = fixture()
  const reported = {
    name: 'chat.eth',
    block: 1234,
    card: record,
    source: 'operator_rpc',
    primary: 'https://other.example.org',
    signer: 'other',
    routes: ['https://other.example.org'],
  }
  const suggestion = operatorRecord('chat.eth', reported)
  expect(suggestion).toEqual({ name: 'chat.eth', block: 1234, card: record })
  for (const changes of [
    { name: 'other.eth' },
    { name: 'Chat.eth' },
    { block: 0 },
    { block: 1.5 },
    { block: 2 ** 54 },
    { source: 'device' },
    { card: record + '/child' },
  ])
    expect(operatorRecord('chat.eth', { ...reported, ...changes })).toBeNull()
  const calls: string[] = []
  const contact = await checkEnsContact(
    'chat.eth',
    suggestion!.card,
    primary,
    signal(),
    async url => {
      calls.push(url)
      return reply(card)
    }
  )
  expect(calls).toEqual([primary + '/.well-known/rchat-card?anchor=1'])
  expect(contact.signer).toBe(kid)
  expect(contact.origin).toBe(primary)
})

test('noncanonical CIDs, unsafe primaries and missing WebAssembly disclose nothing', async () => {
  const { record } = fixture()
  let requests = 0
  const refuse: AnchorRequest = async () => {
    requests++
    throw Error()
  }
  for (const value of [
    record.slice(7),
    record + '/',
    record + '?k=v',
    record + '#a',
    record + '\n',
    ' ' + record,
    record.toUpperCase(),
    record.slice(0, -1) + 'b',
    'ipfs://bafkreiz' + 'a'.repeat(51),
    'https://other.example.org',
  ]) {
    expect(ensCardCid(value)).toBeNull()
    await expect(checkEnsContact('chat.eth', value, primary, signal(), refuse)).rejects.toThrow()
  }
  for (const address of [
    'chat.eth',
    'https://chat.eth',
    'https://chat.onion',
    'https://chat.i2p',
    'http://chat.example.org',
    'https://chat.example.org:443',
    'https://CHAT.example.org',
    'https://chat.example.org.',
    'https://host',
    'https://user:pass@chat.example.org',
    'https://127.0.0.1',
    'https://[::1]',
    'https://host.local',
    'https://x.localhost',
    primary + '/',
    primary + '?',
    primary + '#',
    primary + '/login',
  ]) {
    expect(ensPrimary(address)).toBe(false)
    await expect(checkEnsContact('foo.eth', record, address, signal(), refuse)).rejects.toThrow()
  }
  await expect(checkEnsContact('chät.eth', record, primary, signal(), refuse)).rejects.toThrow()
  own(capabilities(), setCapabilities)
  setCapabilities({ wasm: false })
  await expect(checkEnsContact('chat.eth', record, primary, signal(), refuse)).rejects.toThrow(
    'cannot verify'
  )
  expect(requests).toBe(0)
})

test('HTTPS confirms the independently entered CID and signature, with a separate identity check', async () => {
  const clock = testClock(now * 1000)
  const { record, kid, card } = fixture()
  const calls: Array<[string, RequestInit]> = []
  const checked = await checkEnsContact(
    'Chat.ETH',
    record,
    primary,
    signal(),
    async (url, init) => {
      calls.push([url, init])
      return reply(card)
    }
  )
  expect(checked).toMatchObject({
    name: 'chat.eth',
    origin: primary,
    signer: kid,
    instance: info.id,
  })
  expect(checked).not.toHaveProperty('verified_by')
  const found = await resolveInstance(checked.origin, async (url, init) => {
    expect(url).toBe(primary + '/api/instance')
    expect(init?.credentials).toBe('omit')
    return Response.json({
      ...info,
      host: new URL(primary).host,
      software: 'rchat',
      api_version: '1.0',
      name: 'Chat',
      features: {},
    })
  })
  const book = { v: 1 as const, instances: [] }
  requireEnsTarget(checked, found.origin, found.info, book)
  expect(
    afterProbe(book, found.origin, found.info.id, { shell: true, pageOrigin: null }).step
  ).toBe('trust')
  expect(book.instances).toEqual([])
  for (const changes of [
    { id: 'other' },
    { public_url: 'https://other.example.org' },
    { api_url: primary + '/other' },
    { ws_url: 'wss://other.example.org/api/ws' },
    { jwks_uri: 'https://other.example.org/.well-known/jwks.json' },
  ]) {
    expect(() => requireEnsTarget(checked, primary, { ...info, ...changes }, book)).toThrow()
  }
  expect(() =>
    requireEnsTarget(checked, primary, info, {
      v: 1,
      instances: [{ origin: primary, id: 'saved', name: 'Chat', accounts: [], guest: true }],
    })
  ).toThrow()
  clock.advance(3_600_000)
  await expect(checked.check()).rejects.toThrow('invalid')
  expect(calls).toHaveLength(1)
  expect(calls[0][0]).toBe(primary + '/.well-known/rchat-card?anchor=1')
  expect(calls[0][1]).toMatchObject({
    method: 'GET',
    credentials: 'omit',
    redirect: 'error',
    cache: 'no-store',
    referrerPolicy: 'no-referrer',
  })
  expect(calls[0][1].headers).toEqual({ Accept: mime })
  expect(calls[0][1].body).toBeUndefined()
})

test('a lying home, mismatched primary, live card and bad signature cannot establish first contact', async () => {
  testClock(now * 1000)
  const right = fixture()
  const other = fixture('https://other.example.org')
  const bad = right.card.slice()
  bad[bad.length - 1] ^= 1
  for (const { record, card } of [
    { record: right.record, card: other.card },
    other,
    fixture(primary, false),
    { record: 'ipfs://' + cid(bad), card: bad },
  ]) {
    await expect(
      checkEnsContact('chat.eth', record, primary, signal(), async () => reply(card))
    ).rejects.toThrow()
  }
})

test('only a bounded, successful card response is read and a cancelled request stays cancelled', async () => {
  for (const response of [
    new Response(null, { status: 302 }),
    new Response('wrong type'),
    reply(new Uint8Array()),
    reply(new Uint8Array(65537)),
    new Response('small', { headers: { 'Content-Type': mime, 'Content-Length': '65537' } }),
  ]) {
    await expect(httpsAnchor(primary, signal(), async () => response)).rejects.toThrow()
  }
  const stop = new AbortController()
  await expect(
    httpsAnchor(primary, stop.signal, async () => {
      stop.abort()
      return reply(Uint8Array.of(1))
    })
  ).rejects.toThrow()
})
