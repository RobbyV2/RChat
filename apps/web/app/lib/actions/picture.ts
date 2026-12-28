import { Download, Images, Maximize2 } from 'lucide-react'
import { client } from '../client/client'
import { shelfOf } from '../media_lightbox'
import { originalPicture, type PictureSubject } from '../original_picture'
import { sharing } from '../platform'
import type { Action, ActionCtx } from './types'

function subjectOf({ target }: ActionCtx): PictureSubject | null {
  switch (target.kind) {
    case 'picture':
      return target.subject
    case 'server':
      return { kind: 'server', server: target.server }
    case 'p2p_server':
      return { kind: 'room', room: target.v.id }
    default:
      return null
  }
}

type PictureAction = 'view' | 'copy' | 'save'

// A slow avatar must not replace a banner opened or dismissed in the meantime.
const pending = new WeakMap<ActionCtx['acct'], Promise<Blob>>()

function pictureFor(ctx: ActionCtx, subject: PictureSubject) {
  const { target, acct, identity } = ctx
  if (target.kind === 'picture' && target.lifetime?.aborted) return null
  return originalPicture(acct, identity ?? null, subject, target.kind === 'picture')
}

async function run(ctx: ActionCtx, action: PictureAction) {
  const subject = subjectOf(ctx)
  if (!subject) return
  const { acct, mark } = ctx
  const peer = ctx.identity ?? null
  const lifetime = ctx.target.kind === 'picture' ? ctx.target.lifetime : undefined
  const current = () => pictureFor(ctx, subject)
  const source = current()
  if (!source) return
  const valid = () =>
    !ctx.signal?.aborted &&
    client.shown() === acct &&
    acct.lifetime.sessionMark() === mark &&
    source.key === current()?.key
  if (!valid()) return
  const platform = sharing(acct, valid)
  const error = (message: string) => {
    if (valid()) acct.store.getState().setError(message)
  }
  const copy = async (bytes: Promise<Blob>) => {
    const original =
      subject.kind === 'remote' && subject.blob?.type === 'image/webp'
        ? undefined
        : source.animated
          ? 'animated'
          : 'still'
    const ok = await platform.copyImage(bytes, original)
    if (!valid()) return
    if (ok) acct.store.getState().showToast('Picture copied')
    else error("Couldn't copy the picture")
  }
  const bytes = source.read().then(blob => {
    if (!valid()) throw new Error('The picture changed')
    return blob
  })
  // Start the platform write during the click; browsers may require this even while the bytes load.
  if (action === 'copy') return copy(bytes)
  if (action === 'view') pending.set(acct, bytes)
  const latest = () => action !== 'view' || pending.get(acct) === bytes
  try {
    const blob = await bytes
    if (!latest()) return
    const base =
      subject.kind === 'banner'
        ? 'profile-banner'
        : subject.kind === 'room' || subject.kind === 'server'
          ? 'server-picture'
          : 'profile-picture'
    const name =
      base + '.' + (blob.type === 'image/jpeg' ? 'jpg' : blob.type.slice('image/'.length))
    const save = () => {
      if (valid() && !platform.saveBlob(name, blob)) error("Couldn't save the picture")
    }
    if (action === 'save') return save()
    const shelf = shelfOf(acct)
    const key = URL.createObjectURL(blob)
    const menu = {
      name,
      verb: 'Save' as const,
      download: save,
      cancel: null,
      extra: [],
      link: null,
      remove: null,
      copyImage: platform.canCopyImage()
        ? () => {
            if (valid()) void copy(Promise.resolve(blob))
          }
        : null,
    }
    shelf.put({
      key,
      message: key,
      index: 0,
      scope: null,
      item: {
        src: key,
        name,
        picture: true,
        own: false,
        fileMask: false,
        size: blob.size,
        alt: null,
      },
      act: () =>
        valid() ? { menu, button: () => null, bytes: () => Promise.resolve(blob) } : null,
    })
    shelf.show(key, ctx.element ?? document.activeElement)
    // A peer's profile may itself be a menu header. The open viewer owns the URL until it
    // closes or its source changes, even when picking the action has dismissed that header.
    const settle = () => {
      if (shelf.state()?.from === key && valid()) return
      for (const off of watches) off()
      shelf.drop(key)
      URL.revokeObjectURL(key)
    }
    const watches = [
      shelf.subscribe(settle),
      acct.store.subscribe(settle),
      client.subscribe(settle),
    ]
    if (peer) watches.push(acct.identities.subscribe(settle), peer.useP2p.subscribe(settle))
    if (lifetime) {
      lifetime.addEventListener('abort', settle)
      watches.push(() => lifetime.removeEventListener('abort', settle))
    }
    settle()
  } catch {
    if (latest()) error("Couldn't load the picture")
  } finally {
    if (action === 'view' && latest()) pending.delete(acct)
  }
}

const pictureAction = (
  action: PictureAction,
  title: string,
  icon: Action['icon'],
  order: number
): Action => ({
  id: 'picture_' + action,
  title,
  icon,
  scope: 'member',
  targets: ['picture', 'server', 'p2p_server'],
  order,
  available: ctx => {
    const subject = subjectOf(ctx)
    return !!subject && pictureFor(ctx, subject) !== null
  },
  disabled: ctx => action === 'copy' && !sharing(ctx.acct).canCopyImage(),
  run: ctx => run(ctx, action),
})

export const pictureActions = [
  pictureAction('view', 'View Picture', Maximize2, 870),
  pictureAction('copy', 'Copy Picture', Images, 871),
  pictureAction('save', 'Save Picture', Download, 872),
]
