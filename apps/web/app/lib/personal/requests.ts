import type { AccountSession } from '../client/session'
import type { P2pApp } from '../p2p/app/runtime'
import { SNIPPETS_ENABLED } from './availability'

interface Writer {
  account: AccountSession
  peer: P2pApp | null
  current(): boolean
  open(text?: string): void
}

const writers = new Map<HTMLTextAreaElement, Writer>()
export function bindSnippets(field: HTMLTextAreaElement, writer: Writer) {
  writers.set(field, writer)
  const focus = () => {
    writers.delete(field)
    writers.set(field, writer)
  }
  field.addEventListener('focus', focus)
  return () => {
    field.removeEventListener('focus', focus)
    if (writers.get(field) === writer) writers.delete(field)
  }
}

export function snippetWriter(account: AccountSession, peer?: P2pApp | null) {
  if (!SNIPPETS_ENABLED) return null
  let picked: Writer | null = null
  for (const [field, writer] of writers) {
    if (writer.account !== account || (peer !== undefined && writer.peer !== peer)) continue
    if (!field.disabled && field.isConnected && field.getClientRects().length && writer.current())
      picked = writer
  }
  return picked
}
