import type { AccountSession } from './client/session'
import type { ComposerClip } from './forward'
import type { P2pApp } from './p2p/app/runtime'
import { errorText } from './slices/ctx'

// A textarea keeps its selection when a composer action takes focus. Replacing that range
// in the field also places the caret before any text that followed it.
export function insertPlace(
  field: HTMLTextAreaElement | null,
  href: string,
  save: (text: string) => void
) {
  if (!field || !field.isConnected || field.disabled || field.readOnly) return false
  const { value, selectionStart, selectionEnd } = field
  const before = selectionStart > 0 && !/\s/.test(value[selectionStart - 1]) ? ' ' : ''
  const after = selectionEnd < value.length && !/\s/.test(value[selectionEnd]) ? ' ' : ''
  const inserted = before + href + after
  const next = value.slice(0, selectionStart) + inserted + value.slice(selectionEnd)
  field.value = next
  field.setSelectionRange(selectionStart + inserted.length, selectionStart + inserted.length)
  save(next)
  field.focus({ preventScroll: true })
  return true
}

export interface DraftLinkTarget {
  identity: P2pApp | null
  available(): boolean
  insert(href: string): boolean
}

const destinations = new WeakMap<AccountSession, Map<HTMLTextAreaElement, DraftLinkTarget>>()
const focused = new WeakMap<AccountSession, HTMLTextAreaElement>()

// A palette opened from a header keeps the last focused writable draft for that account.
export function bindDraftLinks(
  account: AccountSession,
  field: HTMLTextAreaElement,
  identity: P2pApp | null,
  save: (text: string) => void,
  current: () => boolean
) {
  const fields = destinations.get(account) ?? new Map<HTMLTextAreaElement, DraftLinkTarget>()
  destinations.set(account, fields)
  const session = account.lifetime.sessionMark()
  const available = (): boolean =>
    account.lifetime.sessionMark() === session &&
    fields.get(field) === target &&
    current() &&
    field.isConnected &&
    !field.disabled &&
    !field.readOnly &&
    field.getClientRects().length > 0
  const target = {
    identity,
    available,
    insert: (href: string) => available() && insertPlace(field, href, save),
  }
  fields.set(field, target)
  const focus = () => focused.set(account, field)
  field.addEventListener('focus', focus)
  if (field.ownerDocument.activeElement === field) focus()
  return () => {
    field.removeEventListener('focus', focus)
    if (fields.get(field) === target) fields.delete(field)
    if (focused.get(account) === field) focused.delete(account)
  }
}

export function draftLinkTarget(account: AccountSession) {
  const fields = destinations.get(account)
  const field = focused.get(account)
  const target = field && fields?.get(field)
  if (target?.available()) return target
  return Array.from(fields?.values() ?? []).find(t => t.available()) ?? null
}

export async function insertCopiedPlace(
  account: AccountSession,
  clip: ComposerClip,
  insert: (href: string) => boolean
) {
  const state = account.store.getState
  try {
    const path = clip.kind === 'link' ? clip.path : await state().forwardLinkPath(clip)
    if (state().forwardClip !== clip) return
    if (!path) return state().showToast("Can't open this message")
    if (insert(account.shareOrigin + path) && clip.kind !== 'link') {
      const identity = clip.source && 'identity' in clip.source ? clip.source.identity : undefined
      state().copyPlaceClip(path, clip, identity)
    }
  } catch (err) {
    if (state().forwardClip === clip) state().setError(errorText(err))
  }
}
