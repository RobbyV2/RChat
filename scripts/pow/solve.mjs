// Reference solver for scripts and self-bots. No dependencies: node or bun.
// const { token } = await trust(base, session) gives the X-Trust-Token value for later requests.
import { createHash } from 'node:crypto'

export const seedOf = challenge =>
  createHash('sha256').update('rchat-pow-seed1\0').update(challenge).digest()

const input = (seed, sub, nonce) => {
  const b = Buffer.alloc(51)
  b.write('rchat-pow1', 0, 'ascii')
  seed.copy(b, 10)
  b[42] = sub
  b.writeBigUInt64LE(nonce, 43)
  return b
}

export const wins = (seed, sub, nonce, target) =>
  createHash('sha256')
    .update(input(seed, sub, nonce))
    .digest()
    .readBigUInt64BE(0) < target

export const solve = (challenge, k, target) => {
  const seed = seedOf(challenge)
  const nonces = []
  for (let sub = 0; sub < k; sub++) {
    let n = 0n
    while (!wins(seed, sub, n, target)) n++
    nonces.push(n)
  }
  return nonces
}

export const wire = nonces =>
  nonces
    .map(n => {
      const b = Buffer.alloc(8)
      b.writeBigUInt64LE(n)
      return b.toString('hex')
    })
    .join('')

// The whole exchange against an instance. `session` is the account's session token, or null for
// a guest. A sign-in token (`cls` 'signin') binds to the address and `username`.
/**
 * @param {string} [username]
 * @param {{headers?: Record<string,string>, minWork?: number}} [options]
 */
export const trust = async (base, session, cls = 'general', username = undefined, options = {}) => {
  const headers = { ...options.headers, 'Content-Type': 'application/json' }
  if (session) headers.Authorization = 'Bearer ' + session
  const post = async (path, body) => {
    const response = await fetch(base + '/api/v1/pow/' + path, {
      method: 'POST',
      headers,
      redirect: 'error',
      body: JSON.stringify(body),
    })
    if (!response.ok) {
      await response.body?.cancel()
      throw new Error('Proof of work ' + path + ' returned HTTP ' + response.status)
    }
    return response.json()
  }
  const c = await post('challenge', { class: cls, username, min_work: options.minWork })
  if (
    c.alg !== 's256' ||
    !Number.isInteger(c.k) ||
    c.k < 1 ||
    c.k > 64 ||
    !c.challenge ||
    !/^[1-9][0-9]{0,19}$/.test(c.target) ||
    BigInt(c.target) >= 1n << 64n
  )
    throw new Error('Invalid proof of work challenge')
  const nonces = solve(c.challenge, c.k, BigInt(c.target))
  return post('token', { challenge: c.challenge, nonces: wire(nonces) })
}
