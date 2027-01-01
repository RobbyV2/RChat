import { describe, expect, test } from 'bun:test'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  SignJWT,
  calculateJwkThumbprint,
  exportJWK,
  generateKeyPair,
  type CryptoKey,
  type JSONWebKeySet,
  type JWK,
} from 'jose'
import { own } from './helpers/fixture'
import { BRIDGE_AUD, BINDING_AUD, BINDING_MAX_TTL } from '../identity/binding'
import { bridgeEnv, linkUrl } from '../p2p/bridge/config'
import { fileDeviceStore } from '../p2p/bridge/device_store'
import { VerifiedBridge, bridgeLabel } from '../p2p/bridge_label'
import { keyId, newKeyPair } from '../p2p/keys'

const ISS = 'https://chat.example.com'
const HOST = 'chat.example.com'
const IK = keyId(newKeyPair().pk)
const PEER = 'rcp-aaaaaaaaaaaaaaaaaaaaaaaaaa'

interface Key {
  jwk: JWK
  priv: CryptoKey
}

const newKey = async (): Promise<Key> => {
  const { publicKey, privateKey } = await generateKeyPair('EdDSA', { extractable: true })
  const jwk = await exportJWK(publicKey)
  jwk.kid = await calculateJwkThumbprint(jwk)
  jwk.alg = 'EdDSA'
  jwk.use = 'sig'
  return { jwk, priv: privateKey }
}

const proof = (key: Key, claims: Record<string, unknown> = {}, ttl = BINDING_MAX_TTL) => {
  const iat = Math.floor(Date.now() / 1000)
  return new SignJWT({ sub: `bridge@${HOST}`, ik: IK, peer: PEER, ...claims })
    .setProtectedHeader({ alg: 'EdDSA', typ: 'JWT', kid: key.jwk.kid })
    .setIssuer((claims.iss as string | undefined) ?? ISS)
    .setAudience((claims.aud as string | undefined) ?? BRIDGE_AUD)
    .setIssuedAt(iat)
    .setExpirationTime(iat + ttl)
    .sign(key.priv)
}

describe('the bridge a device shows as one', () => {
  test('is the one its own instance signed for', async () => {
    const key = await newKey()
    const keys: JSONWebKeySet = { keys: [key.jwk] }
    const bridge = await VerifiedBridge.of(await proof(key), { host: HOST, keys })
    expect(bridge).not.toBeNull()
    expect([bridge!.ik, bridge!.peer, bridge!.host]).toEqual([IK, PEER, HOST])
    expect(bridge!.label).toBe('Widget bridge (chat.example.com)')
    expect(bridgeLabel('a.example')).toBe('Widget bridge (a.example)')
    expect(bridge!.until).toBeGreaterThan(Date.now())
  })

  test('is nobody for a statement that does not check out', async () => {
    const key = await newKey()
    const other = await newKey()
    const keys: JSONWebKeySet = { keys: [key.jwk] }
    const at = { host: HOST, keys }
    const rows: [string, Promise<string>, typeof at][] = [
      ['another instance signed it', proof(key), { host: 'other.example', keys }],
      ['an issuer that is not this instance', proof(key, { iss: 'https://other.example' }), at],
      ['a binding, not a bridge statement', proof(key, { aud: BINDING_AUD }), at],
      ['a key the instance does not have', proof({ ...other, jwk: key.jwk }), at],
      ['a subject on another host', proof(key, { sub: 'bridge@other.example' }), at],
      ['no identity', proof(key, { ik: 7 }), at],
      ['an identity that is no key', proof(key, { ik: 'bridge' }), at],
      ['no peer id', proof(key, { peer: '' }), at],
      ['a lifetime past a week', proof(key, {}, BINDING_MAX_TTL + 3600), at],
      ['expired', proof(key, {}, -120), at],
    ]
    for (const [what, token, opts] of rows)
      expect([what, await VerifiedBridge.of(await token, opts)]).toEqual([what, null])
    expect(await VerifiedBridge.of('not a token', at)).toBeNull()
  })
})

describe('the settings of the bridge process', () => {
  test('device changes preserve an unreadable file and resume after repair', () => {
    const dir = own(mkdtempSync(join(tmpdir(), 'bridge-device-')), d =>
      rmSync(d, { recursive: true, force: true })
    )
    const path = join(dir, 'device.json')
    const store = fileDeviceStore(path)
    expect(store.read('one')).toBeNull()
    expect(store.write('one', 'first')).toBe(true)
    const original = readFileSync(path, 'utf8')
    for (const contents of ['{', '{"one":"first","two":1}']) {
      writeFileSync(path, contents)
      expect(store.read('one')).toBeNull()
      expect(store.write('two', 'second')).toBe(false)
      expect(store.write('one', null)).toBe(false)
      expect(readFileSync(path, 'utf8')).toBe(contents)
    }
    writeFileSync(path, original)
    expect(store.write('two', 'second')).toBe(true)
    expect(store.read('one')).toBe('first')
    expect(store.write('one', null)).toBe(true)
    expect(store.read('two')).toBe('second')
  })

  test('come from its environment, with the secret from a file too', () => {
    expect(bridgeEnv({ BRIDGE_SECRET: ' s1 ', SERVER_PORT: '4100' })).toEqual({
      apiUrl: 'http://127.0.0.1:4100',
      secret: 's1',
      dataDir: '/data/bridge',
    })
    const dir = own(mkdtempSync(join(tmpdir(), 'bridge-env-')), d =>
      rmSync(d, { recursive: true, force: true })
    )
    const file = join(dir, 'secret')
    writeFileSync(file, 'from-file\n')
    expect(
      bridgeEnv({
        BRIDGE_SECRET_FILE: file,
        BRIDGE_API_URL: 'https://api.internal:8443/x',
        BRIDGE_DATA_DIR: '/var/bridge',
      })
    ).toEqual({ apiUrl: 'https://api.internal:8443', secret: 'from-file', dataDir: '/var/bridge' })
    expect(linkUrl('http://127.0.0.1:4100')).toBe('ws://127.0.0.1:4100/api/v1/internal/bridge/link')
    expect(linkUrl('https://api.internal:8443')).toBe(
      'wss://api.internal:8443/api/v1/internal/bridge/link'
    )
  })

  test('a missing or malformed one is named', () => {
    const says = (env: Record<string, string>) => {
      try {
        bridgeEnv(env)
        return null
      } catch (e) {
        return (e as Error).message
      }
    }
    expect(says({})).toBe('BRIDGE_SECRET or BRIDGE_SECRET_FILE must be set')
    expect(says({ BRIDGE_SECRET: '  ' })).toBe('BRIDGE_SECRET or BRIDGE_SECRET_FILE must be set')
    expect(says({ BRIDGE_SECRET_FILE: '/nonexistent/secret' })).toBe(
      'BRIDGE_SECRET_FILE cannot be read'
    )
    expect(says({ BRIDGE_SECRET: 's', BRIDGE_API_URL: 'ftp://x' })).toBe(
      'BRIDGE_API_URL must be an http or https URL'
    )
    expect(says({ BRIDGE_SECRET: 's', BRIDGE_API_URL: 'nope' })).toBe(
      'BRIDGE_API_URL must be an http or https URL'
    )
  })
})
