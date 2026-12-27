import type { Page } from '../../load'
import { jsonOr, record, str } from '../../schema'
import type { P2pStore } from '../db'
import { isContact } from '../letters/store'
import { LOCAL, type Local } from '../limits'
import type { P2pNode } from '../node'
import { realClock, type Clock, type Session } from '../session'
import { readImage, type ImageTarget } from './image'
import { prepareImage, previewBlob, type ImageOptions } from './image_files'
import { sealImages } from './records'
import { afterPublication, isPostId, PAGE_SIZE, type Audience, type PeerPost } from './model'
import { change, follows, readPage, type PostPage, type Query } from './store'
import { PostSessions } from './transport'

export type { PeerPost, Audience } from './model'
export type { PostImage } from './image'
export { POST_LENGTH } from './model'

interface Options extends ImageOptions {
  node: P2pNode
  store: P2pStore
  clock?: Clock
  current?: () => boolean
  follow?: Local['follow']
}

const empty = (): Page<PeerPost> => ({ items: [], next: null })

// The node can reset its identity without restarting. Every UI operation
// carries the identity that opened the view, including edit and delete.
export class PeerProfilePosts {
  private readonly sessions: PostSessions
  private readonly clock: Clock
  private readonly node: P2pNode
  private readonly store: P2pStore
  private readonly unwatch: () => void
  private readonly files: Local['files']
  private stopped = false
  private listeners = new Set<() => void>()
  private version = 0

  constructor(private options: Options) {
    this.node = options.node
    this.store = options.store
    this.clock = options.clock ?? realClock
    this.files = options.files ?? LOCAL.files
    const follow = options.follow ?? LOCAL.follow
    this.sessions = new PostSessions(
      this.node,
      this.clock,
      {
        changed: this.changed,
        images: () => this.imagesEnabled(),
        allowed: (owner, session) => this.allowed(owner, session),
        read: async (owner, reader, query) =>
          this.visiblePage(await readPage(this.store, owner, reader, query)),
      },
      follow.deliverPerMin
    )
    let owner = this.node.ik
    let moved = this.node.moved
    this.unwatch = this.node.onChange(() => {
      if (this.sessions.lostAccess(owner) || owner !== this.node.ik || moved !== this.node.moved) {
        owner = this.node.ik
        moved = this.node.moved
        this.changed()
      }
    })
  }

  subscribe = (fn: () => void) => {
    this.listeners.add(fn)
    return () => void this.listeners.delete(fn)
  }
  revision = () => this.version
  private changed = () => {
    ++this.version
    this.sessions.cancelImages()
    for (const fn of this.listeners) fn()
  }

  stop() {
    if (this.stopped) return
    this.stopped = true
    this.unwatch()
    this.sessions.stop()
    this.changed()
    this.listeners.clear()
  }

  private current(owner: string) {
    return (
      !this.stopped &&
      !this.store.closed &&
      this.node.ik === owner &&
      !this.node.moved &&
      (this.options.current?.() ?? true)
    )
  }

  private assertCurrent(owner: string) {
    if (!this.current(owner)) throw new Error('This P2P identity changed. Reopen Posts.')
  }

  private allowed(owner: string, s: Session) {
    return (
      this.current(owner) &&
      s.state === 'ready' &&
      !!s.remote &&
      s.remote.ik !== owner &&
      isContact(this.node.contact(s.remote.ik)) &&
      this.node.readySessions(s.remote.ik).includes(s)
    )
  }

  imagesEnabled() {
    return this.current(this.node.ik) && (this.options.enabled?.() ?? true)
  }

  imagesChanged() {
    this.sessions.invalidate(this.node.ik)
    this.changed()
  }

  private async write(owner: string, op: Parameters<typeof change>[2], image?: Blob | null) {
    this.assertCurrent(owner)
    if (await this.node.sendingPaused()) throw new Error('Sending is paused for this identity.')
    const current = () => this.current(owner) && (!image || this.imagesEnabled())
    if (op.op === 'publish' || op.op === 'edit') {
      if (!current()) throw new Error('P2P attachments are turned off.')
      op.image = image && (await prepareImage(image, this.options))
      if (op.image && current()) await sealImages(this.store.sealing, owner)
    }
    const result = await change(this.store, owner, op, this.clock.now(), current)
    this.assertCurrent(owner)
    if (result.shared) this.sessions.invalidate(owner)
    this.changed()
    return result.post
  }

  async publish(owner: string, body: string, audience: Audience, image?: Blob | null) {
    return (await this.write(owner, { op: 'publish', body, audience }, image))!
  }

  async edit(owner: string, id: string, body: string, audience: Audience, image?: Blob | null) {
    return (await this.write(owner, { op: 'edit', id, body, audience }, image))!
  }

  async delete(owner: string, id: string) {
    await this.write(owner, { op: 'delete', id })
  }

  async follow(owner: string, author: string, on: boolean) {
    await this.write(owner, { op: 'follow', peer: author, on })
  }

  async follows(owner: string) {
    this.assertCurrent(owner)
    const list = await follows(this.store, owner)
    this.assertCurrent(owner)
    return list.filter(peer => peer !== owner && isContact(this.node.contact(peer)))
  }

  // A local image restriction leaves the post's text and pagination intact
  // and cannot delete a previously stored thumbnail on a later text edit.
  private visiblePage(page: PostPage): PostPage {
    if (page.items.every(post => !post.image || readImage(post.image, this.files))) return page
    return {
      items: page.items.map(post => {
        if (!post.image || readImage(post.image, this.files)) return post
        const { image: _image, ...text } = post
        return text
      }),
      next: page.next,
    }
  }

  private async read(
    owner: string,
    author: string,
    query: Query,
    signal?: AbortSignal
  ): Promise<PostPage> {
    this.assertCurrent(owner)
    if (
      (query.id !== null && !isPostId(query.id)) ||
      (query.before !== null && !isPostId(query.before))
    )
      return empty()
    if (owner === author) {
      const page = await readPage(this.store, owner, owner, query)
      this.assertCurrent(owner)
      return this.visiblePage(page)
    }
    const s = this.node.readySessions(author)[0]
    if (!s || !this.allowed(owner, s)) return empty()
    const page = await this.sessions.fetch(owner, s, query, signal)
    this.assertCurrent(owner)
    return page && this.allowed(owner, s) ? this.visiblePage(page) : empty()
  }

  list(owner: string, author: string, before: string | null = null): Promise<Page<PeerPost>> {
    return this.read(owner, author, { id: null, before })
  }

  async get(owner: string, author: string, id: string) {
    if (!isPostId(id)) return null
    return (await this.read(owner, author, { id, before: null })).items[0] ?? null
  }

  // Never read a cached remote image. Bind both the request and the async
  // image decode to this view and to the exact revision advertised on the post.
  async preview(owner: string, post: ImageTarget, signal?: AbortSignal): Promise<Blob | null> {
    const { author, id } = post
    const image = readImage(post.image, this.files)
    const version = this.version
    const live = () =>
      !signal?.aborted &&
      version === this.version &&
      this.current(owner) &&
      this.imagesEnabled() &&
      (owner === author ||
        (isContact(this.node.contact(author)) && this.node.readySessions(author).length > 0))
    if (!image || !isPostId(id) || !live()) return null
    try {
      const page = await this.read(owner, author, { id, before: null, image: image.id }, signal)
      const found = page.items[0]
      if (!live() || found?.image?.id !== image.id) return null
      const blob = await previewBlob(found, page.thumbnail, this.options)
      return live() ? blob : null
    } catch (error) {
      if (live()) throw error
      return null
    }
  }

  // Merge at most one page per followed contact. The continuation stays on
  // this device. Each contact sees only the cursor for their own profile.
  async following(owner: string, before: string | null = null): Promise<Page<PeerPost>> {
    const revision = this.version
    const cursors: Record<string, string> = jsonOr(before, record(str()), {})
    const authors = (await this.follows(owner)).filter(
      a => (before === null || Object.hasOwn(cursors, a)) && this.node.readySessions(a).length > 0
    )
    const pages = await Promise.all(
      authors.map(author => this.list(owner, author, cursors[author] || null))
    )
    this.assertCurrent(owner)
    // An author may have withdrawn a post while a different contact was
    // still answering. The revision subscriber has already begun a fresh read.
    if (revision !== this.version) return empty()
    const items = pages
      .flatMap(page => page.items)
      .sort((a, b) => (a.id === b.id ? b.author.localeCompare(a.author) : a.id < b.id ? 1 : -1))
      .slice(0, PAGE_SIZE)
    const next: Record<string, string> = {}
    for (const [i, author] of authors.entries()) {
      const page = pages[i]
      const used = items.filter(post => post.author === author)
      // If other authors filled the page, anchor this author's first unread
      // post too. New publications belong at the top, never on an older page.
      if (page.next || used.length < page.items.length)
        next[author] = used.at(-1)?.id ?? (cursors[author] || afterPublication(page.items[0]))
    }
    return { items, next: Object.keys(next).length ? JSON.stringify(next) : null }
  }
}
