// Release verification uses only public files. The updater checks the same two
// Minisign signatures, over the package digest and the signature with its trusted comment.
import { Buffer } from 'node:buffer'
import process from 'node:process'
import { createHash, createPublicKey, verify } from 'node:crypto'
import { createReadStream, lstatSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { updateTargets } from './update_targets.mjs'

const decode = (encoded, size) => {
  if (typeof encoded !== 'string' || !encoded || encoded.length > 8192)
    throw new Error('Invalid updater key or signature')
  const bytes = Buffer.from(encoded, 'base64')
  if ((size !== undefined && bytes.length !== size) || bytes.toString('base64') !== encoded)
    throw new Error('Invalid updater key or signature encoding')
  return bytes
}

const lines = (text, count) => {
  const parts = decode(text.trim()).toString('utf8').trimEnd().split(/\r?\n/)
  if (parts.length !== count) throw new Error('Invalid updater key or signature layout')
  return parts
}

const fileSize = (path, limit) => {
  const file = lstatSync(path)
  if (!file.isFile() || !file.size || file.size > limit)
    throw new Error(`Invalid release file: ${path}`)
  return file.size
}

export async function verifyPackage(path, signature, pubkey, version, signedName) {
  const key = decode(lines(pubkey, 2)[1], 42)
  const [, packet, comment, seal] = lines(signature, 4)
  const signed = decode(packet, 74)
  if (
    !['Ed', 'ED'].includes(key.toString('latin1', 0, 2)) ||
    signed.toString('latin1', 0, 2) !== 'ED' ||
    !signed.subarray(2, 10).equals(key.subarray(2, 10))
  )
    throw new Error(`Unexpected updater key or algorithm for ${signedName}`)

  const publicKey = createPublicKey({
    key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), key.subarray(10)]),
    format: 'der',
    type: 'spki',
  })
  const sig = signed.subarray(10)
  const trusted = comment.slice('trusted comment: '.length)
  const [timestamp, file, release, ...extra] = trusted.split('\t')
  if (
    !comment.startsWith('trusted comment: ') ||
    !verify(null, Buffer.concat([sig, Buffer.from(trusted)]), publicKey, decode(seal, 64)) ||
    !/^timestamp:\d+$/.test(timestamp) ||
    file !== `file:${signedName}` ||
    release !== `version:${version}` ||
    extra.length
  )
    throw new Error(`Invalid signed filename or version for ${signedName}`)

  const size = fileSize(path, 512 * 1024 * 1024)
  let read = 0
  const hash = createHash('blake2b512')
  for await (const chunk of createReadStream(path)) {
    read += chunk.length
    if (read > size) throw new Error(`Changed during verification: ${signedName}`)
    hash.update(chunk)
  }
  if (read !== size || !verify(null, hash.digest(), publicKey, sig))
    throw new Error(`Invalid package signature for ${signedName}`)
}

// Build paths from the release contract, never from a URL in a manifest. Older client
// aliases have to name the same URL and signature as the exact installer target.
export function packagesFor(manifest, { repo, tag, version, channel }) {
  if (
    typeof version !== 'string' ||
    version.length > 96 ||
    !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version) ||
    manifest.version !== version
  )
    throw new Error('Invalid updater version')
  const weekly = /^\d+\.\d+\.\d+-weekly\.(\d{4})(\d{2})(\d{2})$/.exec(version)
  if (channel === 'weekly') {
    if (!weekly || weekly[1] === '0000') throw new Error('Invalid weekly version')
    const date = `${weekly[1]}-${weekly[2]}-${weekly[3]}`
    const day = new Date(date + 'T00:00:00Z')
    if (
      !Number.isFinite(day.getTime()) ||
      day.toISOString().slice(0, 10) !== date ||
      tag !== `weekly-${date}`
    )
      throw new Error('Invalid weekly tag')
  } else if (channel !== 'stable' || tag !== version) {
    throw new Error('Invalid updater channel or tag')
  }
  if (!/^[\w-]+\/[\w-][\w.-]*$/.test(repo)) throw new Error('Invalid updater repository')
  const pending = new Set(Object.keys(manifest.platforms))
  const packages = []
  for (const [name, targets] of Object.entries(updateTargets(version))) {
    const url = `https://github.com/${repo}/releases/download/${tag}/${name}`
    const signature = manifest.platforms[targets[0]]?.signature
    for (const target of targets) {
      const item = manifest.platforms[target]
      if (
        !pending.delete(target) ||
        item?.url !== url ||
        typeof signature !== 'string' ||
        !signature ||
        item.signature !== signature
      )
        throw new Error(`Invalid updater target: ${target}`)
    }
    packages.push({ name, signature })
  }
  if (pending.size) throw new Error('Unexpected updater targets')
  return packages
}

export async function verifyManifest(dir, pubkey, release) {
  const path = join(dir, 'latest.json')
  fileSize(path, 128 * 1024)
  const manifest = JSON.parse(readFileSync(path, 'utf8'))
  if (!pubkey) throw new Error('Missing updater public key')
  for (const { name, signature } of packagesFor(manifest, release)) {
    const sidecar = join(dir, name + '.sig')
    fileSize(sidecar, 8192)
    if (readFileSync(sidecar, 'utf8').trim() !== signature)
      throw new Error(`Mismatched signature file: ${name}`)
    const signedName = name.endsWith('.app.tar.gz') ? 'RChat.app.tar.gz' : name
    await verifyPackage(join(dir, name), signature, pubkey, release.version, signedName)
  }
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  await verifyManifest(process.argv[2], process.env.UPDATER_PUBKEY, {
    repo: process.env.GITHUB_REPOSITORY,
    channel: process.env.CHANNEL,
    tag: process.env.TAG,
    version: process.env.VERSION,
  })
}
