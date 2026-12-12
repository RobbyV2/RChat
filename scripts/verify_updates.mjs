// Read only the public release artifacts. The updater uses the same two Minisign signatures:
// Ed25519 over BLAKE2b-512 of the package, then over the signature and its trusted comment.
import { createHash, createPublicKey, verify } from 'node:crypto'
import { createReadStream, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'

const decode = (encoded, size) => {
  const bytes = Buffer.from(encoded, 'base64')
  if ((size !== undefined && bytes.length !== size) || bytes.toString('base64') !== encoded)
    throw new Error('Invalid updater key or signature encoding')
  return bytes
}

const lines = text => decode(text.trim()).toString('utf8').trimEnd().split(/\r?\n/)

export async function verifyPackage(path, signature, pubkey, version, signedName) {
  const key = decode(lines(pubkey)[1], 42)
  const [, packet, comment, seal] = lines(signature)
  const signed = decode(packet, 74)
  if (
    key.toString('ascii', 0, 2) !== 'Ed' ||
    signed.toString('ascii', 0, 2) !== 'ED' ||
    !signed.subarray(2, 10).equals(key.subarray(2, 10))
  ) throw new Error(`Unexpected updater key or algorithm for ${signedName}`)

  const publicKey = createPublicKey({
    key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), key.subarray(10)]),
    format: 'der',
    type: 'spki',
  })
  const sig = signed.subarray(10)
  const trusted = Buffer.from(comment.slice('trusted comment: '.length))
  if (
    !comment.startsWith('trusted comment: ') ||
    !verify(null, Buffer.concat([sig, trusted]), publicKey, decode(seal, 64)) ||
    !trusted.toString().endsWith(`\tfile:${signedName}\tversion:${version}`) ||
    trusted.toString().split('\t').length !== 3
  ) throw new Error(`Invalid signed filename or version for ${signedName}`)

  const { size } = statSync(path)
  if (!size || size > 512 * 1024 * 1024) throw new Error(`Invalid package size for ${signedName}`)
  const hash = createHash('blake2b512')
  for await (const chunk of createReadStream(path)) hash.update(chunk)
  if (!verify(null, hash.digest(), publicKey, sig))
    throw new Error(`Invalid package signature for ${signedName}`)
}

export async function verifyManifest(dir, pubkey, version) {
  const raw = readFileSync(join(dir, 'latest.json'))
  if (raw.length > 128 * 1024) throw new Error('Updater manifest too large')
  const manifest = JSON.parse(raw.toString('utf8'))
  if (manifest.version !== version || !pubkey) throw new Error('Missing updater version or public key')
  const seen = new Map()
  for (const { url, signature } of Object.values(manifest.platforms)) {
    const name = new URL(url).pathname.split('/').pop()
    if (!/^[A-Za-z0-9][A-Za-z0-9_.-]+$/.test(name)) throw new Error('Invalid asset name')
    if (seen.has(name)) {
      if (seen.get(name) !== signature) throw new Error(`Conflicting signatures for ${name}`)
      continue
    }
    const signedName = name.endsWith('.app.tar.gz') ? 'RChat.app.tar.gz' : name
    await verifyPackage(join(dir, name), signature, pubkey, version, signedName)
    seen.set(name, signature)
  }
  if (!seen.size) throw new Error('Empty updater manifest')
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  await verifyManifest(process.argv[2], process.env.UPDATER_PUBKEY, process.env.VERSION)
}
