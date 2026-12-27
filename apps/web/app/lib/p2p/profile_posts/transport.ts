import { b64u, bytesOf, randomBytes } from '../canonical'
import type { Message } from '../frames'
import type { P2pNode } from '../node'
import { RateWindow } from '../rate'
import type { Clock, Session } from '../session'
import { malformed, volume } from '../strike'
import { checkedImage, isImageId } from './image'
import { isPostId, PAGE_SIZE, readPost, type PeerPost } from './model'
import type { PostPage, Query } from './store'

type Result = PostPage
interface Call {
  session: Session
  query: Query
  finish(page: Result | null): void
}

interface Access {
  allowed(owner: string, s: Session): boolean
  images(): boolean
  read(owner: string, reader: string, query: Query): Promise<Result>
  changed(): void
}

function token(value: unknown): value is string {
  return typeof value === 'string' && value.length === 22 && !!bytesOf(value, 16)
}

function reply(m: Message, author: string, { id, before, image }: Query): Result | null {
  if (!Array.isArray(m.items) || m.items.length > (id ? 1 : PAGE_SIZE)) return null
  const items: PeerPost[] = []
  let last = before
  for (const raw of m.items) {
    const post = readPost(raw, author, false)
    if (!post || (id && post.id !== id) || (last && post.id >= last)) return null
    items.push(post)
    last = post.id
  }
  if (m.next !== null && (items.length !== PAGE_SIZE || m.next !== last)) return null
  if (image && items.length) {
    const post = items[0]
    if (
      post.image?.id !== image ||
      typeof m.thumbnail !== 'string' ||
      !checkedImage(post, m.thumbnail)
    )
      return null
    return { items, next: null, thumbnail: m.thumbnail }
  }
  return { items, next: m.next === null ? null : last }
}

// Read directly from the author on an existing authenticated session. No
// offline replicas, forwarded posts, read receipts or shared follower lists.
export class PostSessions {
  private calls = new Map<string, Call>()
  private watched = new WeakSet<Session>()
  private asked = new Set<Session>()

  constructor(
    private node: P2pNode,
    private clock: Clock,
    private access: Access,
    private perMinute: number
  ) {
    node.use({
      attach: s => this.attach(s),
      ready: s => {
        if (access.allowed(node.ik, s)) access.changed()
      },
    })
  }

  private cancel(s?: Session) {
    for (const call of this.calls.values()) if (!s || call.session === s) call.finish(null)
  }

  stop() {
    this.cancel()
    this.asked.clear()
  }

  lostAccess(owner: string) {
    let lost = false
    for (const s of this.asked) {
      if (this.access.allowed(owner, s)) continue
      this.asked.delete(s)
      this.cancel(s)
      lost = true
    }
    return lost
  }

  cancelImages() {
    for (const call of this.calls.values()) if (call.query.image) call.finish(null)
  }

  private attach(s: Session) {
    const owner = this.node.ik
    const allowed = () => this.access.allowed(owner, s)
    const reads = new RateWindow(60_000, this.perMinute)
    const images = new RateWindow(60_000, this.perMinute)
    const notices = new RateWindow(60_000, this.perMinute)
    s.onClose(() => {
      this.cancel(s)
      if (this.asked.delete(s)) this.access.changed()
    })
    s.on('posts_read', async m => {
      if (!allowed()) return
      const { request, id, before, image } = m
      if (
        !token(request) ||
        (id !== null && !isPostId(id)) ||
        (before !== null && !isPostId(before)) ||
        (image !== undefined && (!id || !isImageId(image))) ||
        (id && before)
      )
        throw malformed('posts_read')
      if (!(image ? images : reads).hit(this.clock.now())) throw volume('posts_read')
      this.watched.add(s)
      const denied = { items: [], next: null }
      const result =
        image && !this.access.images()
          ? denied
          : await this.access.read(owner, s.remote!.ik, { id, before, image })
      if (!allowed()) return
      const page = this.access.images()
        ? result
        : image
          ? denied
          : {
              items: result.items.map(({ image: _image, ...post }) => post),
              next: result.next,
            }
      await s.send({ t: 'posts_page', request, ...page })
    })
    s.on('posts_page', m => {
      if (!allowed()) return
      if (!token(m.request)) throw malformed('posts_page')
      const pending = this.calls.get(m.request)
      if (!pending || pending.session !== s) return
      const page = reply(m, s.remote!.ik, pending.query)
      pending.finish(page)
      if (!page) throw malformed('posts_page')
    })
    s.on('posts_changed', () => {
      if (!allowed() || !this.asked.has(s)) return
      if (!notices.hit(this.clock.now())) throw volume('posts_changed')
      this.access.changed()
    })
  }

  // A notification carries no post id, preview or other content. A new read
  // applies the latest audience, including when a contact post became private.
  invalidate(owner: string) {
    for (const s of this.node.allReady())
      if (this.watched.has(s) && this.access.allowed(owner, s))
        void s.send({ t: 'posts_changed' }).catch(() => {})
  }

  fetch(owner: string, s: Session, query: Query, signal?: AbortSignal): Promise<Result | null> {
    if (signal?.aborted || !this.access.allowed(owner, s)) return Promise.resolve(null)
    const request = b64u(randomBytes(16))
    this.asked.add(s)
    return new Promise(resolve => {
      const finish = (page: Result | null) => {
        if (!this.calls.delete(request)) return
        signal?.removeEventListener('abort', abort)
        this.clock.clear(timer)
        resolve(page)
      }
      const abort = () => finish(null)
      // Earlier clients ignore the frame and keep the session open.
      const timer = this.clock.set(() => finish(null), 5000)
      this.calls.set(request, { session: s, query, finish })
      signal?.addEventListener('abort', abort, { once: true })
      void s.send({ t: 'posts_read', request, ...query }).catch(() => finish(null))
    })
  }
}
