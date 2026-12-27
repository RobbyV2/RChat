import {
  MAX_BLOCKS,
  blockKey,
  moveBlock,
  parseLayout,
  type Audience,
  type Block,
  type PreviewLayout,
} from './preview'

export type BlockKind = Block['kind']

export function changeBlock(
  draft: PreviewLayout,
  current: Block,
  next: Block | null
): PreviewLayout {
  const blocks = draft.blocks.flatMap(b => (b !== current ? [b] : next ? [next] : []))
  return { v: 1, blocks }
}

export function withAudience(block: Block, audience: Audience): Block {
  switch (block.kind) {
    case 'note':
    case 'about':
    case 'topics':
      return { ...block, audience }
    default:
      return block
  }
}

export function candidate(draft: PreviewLayout): PreviewLayout | null {
  const blocks = draft.blocks.map((block): Block => {
    if (block.kind === 'channel' && !block.snippet) {
      const { snippet: _, ...channel } = block
      return channel
    }
    if (block.kind === 'topics') return { ...block, tags: block.tags.map(tag => tag.trim()) }
    if (block.kind === 'note') return { ...block, text: block.text.trim() }
    return block
  })
  return parseLayout({ v: 1, blocks })
}

export function move(draft: PreviewLayout, block: Block, by: -1 | 1) {
  return moveBlock(draft, blockKey(block), by)
}

export function add(
  draft: PreviewLayout,
  kind: BlockKind,
  ids: readonly string[],
  app?: number
): PreviewLayout {
  if (draft.blocks.length >= MAX_BLOCKS) return draft
  const existing = new Set(draft.blocks.map(blockKey))
  const next = (): Block | null => {
    switch (kind) {
      case 'channel': {
        const id = ids.find(id => !existing.has('channel/' + id))
        return id ? { kind, id, audience: 'members' } : null
      }
      case 'note':
        return { kind, text: '', audience: 'members' }
      case 'topics':
        return { kind, tags: [''], audience: 'members' }
      case 'app':
        return app ? { kind, app, audience: 'members' } : null
      default:
        return { kind, audience: 'members' }
    }
  }
  const block = next()
  if (!block || existing.has(blockKey(block))) return draft
  return { v: 1, blocks: [...draft.blocks, block] }
}
