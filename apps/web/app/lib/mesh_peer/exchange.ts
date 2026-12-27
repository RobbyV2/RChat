import { b64u, bytesOf, fromB64u, randomBytes } from '../p2p/canonical'
import {
  hybridSignTagged,
  isHybridSig,
  pinDigest,
  verifyHybrid,
  verifyHybridTagged,
} from '../p2p/keys'
import type { Message } from '../p2p/frames'
import type { PeerScope } from './access'
import type { MeshReader, PeerRules } from './rules'

const TAG = 'rchat-p2p-mesh-keys-v1\0'
const ASK = 'meshask1'
const ANSWER = 'meshkey1'
const unavailable = () =>
  new Error('Mesh needs both devices online in this conversation. Try again.')
const ignore = () => {}

export interface DayKeys {
  day: number
  own: MeshReader
  peer: MeshReader
}

export function clearKeys(keys: readonly DayKeys[]) {
  for (const pair of keys) {
    pair.own.free()
    pair.peer.free()
  }
}

// Only after both users select each other. Direct key messages travel on
// the admitted hybrid session, never as a DAG event, over radio or to Waku.
// Both device signatures bind the sender's fresh generation to the other
// device's single-use challenge and the same evaluated room ACL.
export async function exchange(scope: PeerScope, rules: PeerRules, signal: AbortSignal) {
  const { session, remote, node, app } = scope
  const grant = await scope.ready()
  const proof = node.deviceProof
  const day = rules.mesh_peer_day(Math.floor(app.owner.time.now() / 1000))
  if (day === undefined || !proof || session.state !== 'ready') throw unavailable()
  signal.throwIfAborted()
  const challenge = b64u(randomBytes(16))
  const sender = randomBytes(32)
  // Exactly one device supplies the members-only route salt. It belongs
  // to this two-device exchange and is replaced with every new generation.
  const localSalt = node.dk < remote.dk ? randomBytes(32) : null
  const context = { position: grant.position, day }
  const keys: DayKeys[] = []
  let detach = ignore
  let stop = ignore
  let cancel = ignore
  let replied = false
  let active = true
  try {
    await new Promise<void>((resolve, reject) => {
      const failed = () => reject(unavailable())
      cancel = failed
      signal.addEventListener('abort', failed, { once: true })
      detach = session.onClose(failed)
      stop = app.owner.time.after(60_000, failed)
      const valid = (m: Message) =>
        active &&
        !signal.aborted &&
        session.state === 'ready' &&
        scope.current() &&
        m.position === context.position &&
        m.day === day &&
        m.to === node.dk &&
        typeof m.ask === 'string' &&
        m.ask.length === 22 &&
        !!bytesOf(m.ask, 16)

      const reply = async (m: Message) => {
        if (replied || !valid(m)) return
        replied = true
        await scope.ready()
        const author = node.author()
        if (!author || !valid(m)) throw unavailable()
        const body = {
          ...context,
          from: node.dk,
          to: remote.dk,
          ask: challenge,
          answer: m.ask,
          key: b64u(sender),
          salt: localSalt ? b64u(localSalt) : '',
        }
        const sig = hybridSignTagged(author.dk.sk, TAG, body)
        await session.send({ t: ANSWER, ...body, up: b64u(proof.up), cert: proof.hcert, sig })
      }
      session.on(ASK, m => reply(m).catch(failed))
      session.on(ANSWER, async m => {
        if (!valid(m) || m.answer !== challenge || m.from !== remote.dk || keys.length) return
        try {
          if (
            typeof m.up !== 'string' ||
            m.up.length > 16384 ||
            !isHybridSig(m.sig) ||
            typeof m.key !== 'string' ||
            m.key.length !== 43 ||
            typeof m.salt !== 'string' ||
            m.salt.length !== (localSalt ? 0 : 43)
          )
            throw unavailable()
          const body = {
            ...context,
            from: remote.dk,
            to: node.dk,
            ask: m.ask,
            answer: challenge,
            key: m.key,
            salt: m.salt,
          }
          const verified = verifyHybrid(remote.ik, remote.dk, fromB64u(m.up), m.cert)
          if (
            !verified ||
            pinDigest(verified.pin) !== remote.hk ||
            !verifyHybridTagged(b64u(verified.dkh), TAG, body, m.sig)
          )
            throw unavailable()
          await reply(m)
          if (!valid(m)) throw unavailable()
          const peer = bytesOf(m.key, 32)
          const salt = localSalt ?? bytesOf(m.salt, 32)
          if (!peer || !salt || m.key === b64u(sender)) throw unavailable()
          try {
            for (const d of [day, day + 1]) {
              const own = rules.mesh_peer_key(salt, sender, grant.scope, d)
              const other = rules.mesh_peer_key(salt, peer, grant.scope, d)
              if (!own || !other) {
                own?.free()
                other?.free()
                throw unavailable()
              }
              keys.push({ day: d, own, peer: other })
            }
          } finally {
            peer.fill(0)
            salt.fill(0)
          }
          resolve()
        } catch {
          failed()
        }
      })
      void session.send({ t: ASK, ...context, to: remote.dk, ask: challenge }).catch(failed)
    })
    signal.throwIfAborted()
    scope.check()
    return keys
  } catch (error) {
    clearKeys(keys)
    throw error
  } finally {
    active = false
    stop()
    detach()
    session.on(ASK, ignore)
    session.on(ANSWER, ignore)
    signal.removeEventListener('abort', cancel)
    sender.fill(0)
    localSalt?.fill(0)
  }
}
