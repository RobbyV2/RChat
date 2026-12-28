'use client'

import { createContext } from 'react'
import type { SavedSnippet } from '../lib/snippets'

export interface AttachmentActions {
  attach(): void
  record?: () => void
}

export interface SnippetAccess {
  items: SavedSnippet[]
  open(files?: AttachmentActions): void
  accept(item: SavedSnippet, start: number, end: number, draft: string): boolean
}
export const SnippetContext = createContext<SnippetAccess | null>(null)
