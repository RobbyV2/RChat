import { createTestMedia } from '../test_media'
import type { Message, WsEvent } from '../../api/gen'
import { madeHere } from '../../photo_details'
import { newP2pId } from '../../p2p'
import { ready } from '../../p2p/core_load'
import { loadPermissionRules } from '../../perms_load'

type Peer = Extract<WsEvent, { type: 'p2p_peer' }>
type Attachment = Pick<Message, 'id' | 'media'>
const { conn, createFileManager } = createTestMedia()
const files = createFileManager()
let ws: WebSocket
let token: string
let grant: ((reply: Peer) => void) | undefined
let hosting: (() => void) | undefined

async function hash(blob: Blob) {
  const digest = await crypto.subtle.digest('SHA-256', await blob.arrayBuffer())
  return [...new Uint8Array(digest)].map(n => n.toString(16).padStart(2, '0')).join('')
}

export const hosted = {
  async open(user: { username: string; token: string }) {
    await Promise.all([loadPermissionRules(), ready()])
    files.setAccount(user.username)
    token = user.token
    ws = new WebSocket(location.origin.replace(/^http/, 'ws') + '/api/v1/ws')
    ws.onmessage = async event => {
      const msg = JSON.parse(event.data) as WsEvent
      if (msg.type === 'p2p_hosted') {
        files.setServeKey(msg.key, msg.peer_id, msg.now)
        await files.reconcile(msg.live, msg.checked)
        if (msg.live.length) hosting?.()
      } else if (msg.type === 'p2p_peer') {
        if (grant) grant(msg)
        else files.granted(msg)
      }
    }
    conn.ws.sendVoice = msg => {
      ws.send(JSON.stringify(msg))
      return true
    }
    await new Promise<void>((resolve, reject) => {
      ws.onerror = () => reject(new Error('Could not open the gateway'))
      ws.onopen = () => {
        ws.send(JSON.stringify({ type: 'auth', token }))
        resolve()
      }
    })
  },
  async post({ dm, seed, size }: { dm: number; seed: number; size: number }): Promise<Attachment> {
    const id = newP2pId()
    const file = madeHere(
      new File(
        [Uint8Array.from({ length: size }, (_, n) => (seed + n * 17) % 251)],
        'transfer.bin',
        { type: 'application/octet-stream' }
      )
    )
    const sha256 = await hash(file)
    await files.stage(id, file, null, sha256)
    const response = await fetch('/api/v1/dms/' + dm + '/messages', {
      method: 'POST',
      headers: { Authorization: 'Bearer ' + token, 'Content-Type': 'application/json' },
      body: JSON.stringify({
        content: '',
        p2p: { filename: file.name, mime: file.type, p2p_id: id, size, sha256 },
      }),
    })
    if (!response.ok)
      throw new Error(
        'DM attachment refused ' + response.status + ' ' + (await response.text()).slice(0, 180)
      )
    const { id: message, media } = (await response.json()) as Message
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('Attachment was not announced')), 10000)
      hosting = () => {
        clearTimeout(timer)
        hosting = undefined
        resolve()
      }
      files.posted(id, message, media?.expires_at)
    })
    return { id: message, media }
  },
  async attachment({ dm, id }: { dm: number; id: number }): Promise<Attachment> {
    const response = await fetch('/api/v1/dms/' + dm + '/messages', {
      headers: { Authorization: 'Bearer ' + token },
    })
    if (!response.ok) throw new Error('Could not read the recipient DM')
    const message = ((await response.json()) as Message[]).find(row => row.id === id)
    if (!message?.media) throw new Error('Missing recipient attachment')
    return { id, media: message.media }
  },
  async receive({ id, media }: Attachment) {
    if (!media?.hoster) throw new Error('Missing sender')
    const source = await files.requestPeer(id)
    const result = await files.download(source.peerId, media.id, {
      token: source.token,
      relays: source.relays,
      size: media.size,
      sha256: media.sha256,
      hoster: media.hoster,
      messageId: id,
      expiresAt: media.expires_at,
    })
    return { size: result.blob.size, verified: result.verified, sha256: await hash(result.blob) }
  },
  async source(request: string) {
    return await new Promise<Peer>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('No grant for the library')), 10000)
      grant = reply => {
        clearTimeout(timer)
        grant = undefined
        resolve(reply)
      }
      ws.send(request)
    })
  },
}
Object.assign(window, { hosted })
