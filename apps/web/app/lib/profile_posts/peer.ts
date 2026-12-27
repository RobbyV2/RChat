import type { P2pApp } from '../p2p/app/runtime'
import { isContact } from '../p2p/letters/store'
import type { PeerProfilePosts } from '../p2p/profile_posts/adapter'
import type { Post, PostSource } from './model'
import { mayPreview, photoLimit, photoProblem } from './photo'

// Bind every operation, including writes from an editor left open, to the specific
// writer and identity that supplied this page. The adapter checks the stored key too.
export function peerPosts(app: P2pApp, peer: PeerProfilePosts, viewer: string): PostSource {
  const contact = (ik: string) => isContact(app.useP2p.getState().contacts.find(c => c.ik === ik))
  const current = () =>
    app.isCurrent() && app.p2p.profilePosts() === peer && app.useP2p.getState().me === viewer
  const imagesEnabled = (author?: string) =>
    current() && peer.imagesEnabled() && (!author || author === viewer || contact(author))
  const check = (original?: Post) => {
    if (!current()) throw new Error('The active P2P identity changed.')
    if (original && (original.user || original.author !== viewer))
      throw new Error('Only the author can change this post.')
  }
  return {
    kind: 'peer',
    viewer,
    imagesEnabled,
    revision: { get: peer.revision, subscribe: peer.subscribe },
    async load(view, before) {
      check()
      const visible = () => !view || view.author === viewer || contact(view.author)
      if (!visible()) return null
      if (view?.id) {
        const post = await peer.get(viewer, view.author, view.id)
        check()
        return post && visible() ? { items: [post], next: null } : null
      }
      const page = view
        ? await peer.list(viewer, view.author, before)
        : await peer.following(viewer, before)
      const following =
        view && view.author !== viewer
          ? (await peer.follows(viewer)).includes(view.author)
          : undefined
      check()
      if (!visible()) return null
      return {
        ...page,
        items: page.items.filter(p => p.author === viewer || contact(p.author)),
        following,
      }
    },
    async preview(post, signal) {
      const image = post.image
      const at = peer.revision()
      const allowed = () =>
        !signal.aborted &&
        peer.revision() === at &&
        imagesEnabled(post.author) &&
        mayPreview(app.owner.store.getState(), 'peer', viewer, post, app.owner.time.now())
      check()
      if (!image || !('id' in image) || !allowed()) return null
      const result = await peer.preview(viewer, { author: post.author, id: post.id, image }, signal)
      check()
      return allowed() ? result : null
    },
    async save(text, audience, original, photo) {
      check(original)
      if (audience !== 'contacts' && audience !== 'only_me')
        throw new Error('Choose a P2P audience.')
      if (photo) {
        if (!imagesEnabled()) throw new Error('P2P attachments are turned off.')
        const problem = photoProblem(photo, 'peer', photoLimit(app.owner.store.getState(), 'peer'))
        if (problem) throw new Error(problem)
      }
      if (original) await peer.edit(viewer, original.id, text, audience, photo)
      else await peer.publish(viewer, text, audience, photo)
    },
    async remove(post) {
      check(post)
      await peer.delete(viewer, post.id)
    },
    async follow(author, on) {
      check()
      await peer.follow(viewer, author, on)
    },
  }
}
