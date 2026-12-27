import { choice, type Infer } from '../schema'
import type { Block } from './preview'

export const previewSize = choice('small', 'wide')
export type BlockSize = Infer<typeof previewSize>

// A v1 card without sizes used one row per block. Keep that wire shape
// when the owner changes a small section back to wide.
export const sizeOf = (block: { size?: BlockSize }) => block.size ?? 'wide'

export function resize(block: Block, size: BlockSize): Block {
  if (size === 'small') return { ...block, size }
  const { size: _, ...wide } = block
  return wide
}
