import type { FollowingPosts, ProfilePost } from '../api/gen'
import { statusOf } from '../api_errors'
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { cell, type Cell } from '../place/live'
import { profileEditBlock } from '../policy'
import { postProblem, type Post, type PostPage, type PostSource } from './model'
import { hostedPhoto, prepareAttachment } from './photo_hosted'
import { reactToPost } from './reactions'

// An edit through a direct link invalidates an open profile too. Each session
// shares only a counter, never post contents, with its other views.
const revisions = new WeakMap<AbortSignal, Cell<number>>()

export function hostedPage(page: FollowingPosts): PostPage {
  return {
    items: page.posts.map(hostedPost),
    next: page.next_before == null ? null : String(page.next_before),
  }
}

export function hostedPost(p: ProfilePost): Post {
  return {
    id: String(p.id),
    author: p.author.username,
    user: p.author,
    body: p.body,
    audience: p.audience,
    created: p.created_at * 1000,
    edited: p.edited_at === null ? null : p.edited_at * 1000,
    ...(p.image ? { image: p.image } : {}),
    ...(p.media ? { media: p.media } : {}),
    ...(p.boosted_by ? { boostedBy: p.boosted_by } : {}),
    ...(p.boosted_at ? { boostedAt: p.boosted_at * 1000 } : {}),
    ...(p.stats ? { stats: p.stats } : {}),
    ...(p.tags?.length ? { tags: p.tags } : {}),
    ...(p.mentions?.length ? { mentions: p.mentions } : {}),
    ...(p.reply_to ? { reply_to: p.reply_to } : {}),
    ...(p.thread_root ? { thread_root: p.thread_root } : {}),
    ...(p.parent_unavailable ? { parent_unavailable: true } : {}),
    ...(p.content_warning ? { content_warning: p.content_warning } : {}),
    ...(p.sensitive ? { sensitive: true } : {}),
    ...(p.activitypub ? { activitypub: true } : {}),
    ...(p.remote ? { remote: true } : {}),
    ...(p.recommend ? { recommend: true } : {}),
    ...(p.recommendation ? { recommendation: p.recommendation } : {}),
    ...(p.poll ? { poll: p.poll } : {}),
  }
}

export function hostedPosts(account: AccountSession, server: string | null): PostSource {
  const signal = account.lifetime.sessionMark()
  const revision = revisions.get(signal) ?? cell(0)
  revisions.set(signal, revision)
  const reader = () => {
    const s = account.store.getState()
    return s.guest ? null : (s.me?.username ?? null)
  }
  const viewer = reader()
  const blocked = (name: string) => account.store.getState().blocked[name] === true
  const check = (action: 'read' | 'write' | 'follow' = 'read', original?: Post) => {
    if (signal.aborted || viewer !== reader()) throw new Error('The active account changed.')
    if (
      action !== 'read' &&
      (!viewer || (original && (!original.user || original.author !== viewer)))
    )
      throw new Error('Only the author can change this post.')
    if (action === 'write') {
      const denied = profileEditBlock(account.store.getState())
      if (denied) throw new Error(denied)
    }
  }
  const changed = () => {
    check()
    revision.set(n => n + 1)
  }

  return {
    kind: 'hosted',
    server,
    viewer,
    revision,
    imagesEnabled: () => !signal.aborted && viewer === reader(),
    async load(view, before, request) {
      check()
      if (view ? blocked(view.author) : !viewer) return null
      const query = { before: before === null ? null : Number(before), limit: 20 }
      try {
        const page = !view
          ? await sendTo(account, ask.call(ops.profile_posts_following, { query, signal: request }))
          : view.id
            ? {
                posts: [
                  await sendTo(
                    account,
                    ask.call(ops.profile_posts_get_post, {
                      path: { username: view.author, id: Number(view.id) },
                      query: { server },
                      signal: request,
                    })
                  ),
                ],
                next_before: null,
              }
            : await sendTo(
                account,
                ask.call(ops.profile_posts_list, {
                  path: { username: view.author },
                  query: { ...query, server },
                  signal: request,
                })
              )
        check()
        if (view && blocked(view.author)) return null
        const items = page.posts
          .filter((p: ProfilePost) => {
            const name = p.author.username
            if (view && (name !== view.author || (view.id && String(p.id) !== view.id)))
              return false
            if (blocked(name)) return false
            if (p.audience === 'private') return viewer === name
            return p.audience === 'public' || (p.audience === 'profile' && viewer !== null)
          })
          .map(hostedPost)
        if (view?.id && !items.length) return null
        return {
          items,
          next: page.next_before == null ? null : String(page.next_before),
          following: 'following' in page ? page.following === true : undefined,
        }
      } catch (e) {
        // Never retain a now-hidden post on refresh or retry anonymously after a refusal.
        const status = statusOf(e)
        if (status === 401 || status === 403 || status === 404) return null
        throw e
      }
    },
    async preview(post, request) {
      const at = revision.get()
      return hostedPhoto(
        account,
        server,
        viewer,
        post,
        AbortSignal.any([signal, request]),
        ops.profile_posts_media.path,
        () => viewer === reader() && at === revision.get()
      )
    },
    async save(text, audience, original, photo, social) {
      check('write', original)
      const problem = postProblem(text)
      if (problem) throw new Error(problem)
      if (audience !== 'profile' && audience !== 'public' && audience !== 'private')
        throw new Error('Choose a profile audience.')
      const image = await prepareAttachment(
        account,
        photo === null && !original ? undefined : photo,
        signal
      )
      check('write', original)
      const { reply_to, poll, ...flags } = social ?? {}
      if (original && (reply_to != null || poll != null))
        throw new Error('A posted reply or poll cannot be replaced.')
      const body = { body: text.trim(), audience, ...image, ...flags }
      if (original)
        await sendTo(
          account,
          ask.call(ops.profile_posts_edit, {
            path: { id: Number(original.id) },
            body: photo === null ? { ...body, remove_image: true } : body,
            signal,
          })
        )
      else
        await sendTo(
          account,
          ask.call(ops.profile_posts_create, {
            body: { ...body, ...(reply_to == null ? {} : { reply_to }), ...(poll ? { poll } : {}) },
            signal,
          })
        )
      changed()
    },
    async react(post, kind, on) {
      check()
      if (!viewer || (on && blocked(post.author))) throw new Error('This post is unavailable.')
      await reactToPost(account, server, post, kind, on, signal)
      changed()
    },
    async remove(post) {
      check('write', post)
      await sendTo(
        account,
        ask.call(ops.profile_posts_delete_post, { path: { id: Number(post.id) }, signal })
      )
      changed()
    },
    async follow(username, on) {
      check('follow')
      if (viewer === username || blocked(username)) throw new Error('This profile is unavailable.')
      const op = on ? ops.profile_posts_follow : ops.profile_posts_unfollow
      await sendTo(account, ask.call(op, { path: { username }, query: { server }, signal }))
      changed()
    },
  }
}
