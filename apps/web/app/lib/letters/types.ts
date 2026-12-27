export type Addr = string
export type Mid = string
export type Cid = string

export type Via = 'author' | 'to' | 'cc' | 'bcc' | 'chain'

export interface LetterMessage {
  id: Mid
  cid: Cid
  parent: Mid | null
  author: Addr
  to: Addr[]
  cc: Addr[]
  subject: string
  body: string
  at: number
}

export interface LetterHolding {
  id: Mid
  cid: Cid
  via: Via
  sharedBy: Addr | null
  read: boolean
  request: boolean
  hidden: boolean
}

export interface LetterThread {
  cid: Cid
  folder: 'inbox' | 'archive' | 'trash' | 'requests'
  left: boolean
}

export interface LetterDraft {
  to: Addr[]
  cc: Addr[]
  bcc: Addr[]
  subject: string
  body: string
  parent?: Mid
  cid?: Cid
  /** The composer requested the sealed lane. */
  sealed?: boolean
}

export interface RecipientChange {
  added: Addr[]
  dropped: Addr[]
}

export interface LetterNode {
  /** The body was removed from this recipient's copy. */
  removed?: boolean
  snapshots?: import('./forward').ForwardQuote[]
  /** Root salt for local peer recognition on a plain signed branch. */
  mixedSalt?: string
  mixedGap?: string
  mixedFiles?: import('./mixed_files').SignedFile[]
  // null is locked. Opened content and keys exist only in this reader.
  opened?: import('./seal_chain').Opened | null
  id: Mid
  parent: Mid | null
  author: Addr
  to: Addr[]
  cc: Addr[]
  // Only the author or the BCC recipient sees BCC names.
  bcc: Addr[] | null
  subject: string
  body: string
  at: number
  via: Via
  sharedBy: Addr | null
  read: boolean
  request: boolean
  hidden: boolean
  depth: number
  branch: number
  added: Addr[]
  dropped: Addr[]
}

export interface ConversationView {
  cid: Cid
  subject: string
  nodes: LetterNode[]
  roots: Mid[]
  leaves: Mid[]
  branches: Mid[][]
  participants: Addr[]
  youLeft: boolean
}

export interface StoredMailbox {
  messages: Map<Mid, LetterMessage>
  holdings: Map<Addr, Map<Mid, LetterHolding>>
  threads: Map<Addr, Map<Cid, LetterThread>>
  // BCC is kept only in the sender's private envelope.
  bcc: Map<Mid, Addr[]>
  next: number
}

export const emptyMailbox = (): StoredMailbox => ({
  messages: new Map(),
  holdings: new Map(),
  threads: new Map(),
  bcc: new Map(),
  next: 1,
})
