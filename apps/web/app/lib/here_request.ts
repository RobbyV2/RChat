import type { LucideIcon } from 'lucide-react'
import type { PlaceTarget } from './message_links'
import type { ComposerList } from './place/composer'

export interface HereFocus {
  id: string
  list: ComposerList
}

export interface HereRequest {
  id: string
  // Includes the account, place and message this form is for.
  key: string
  title: string
  icon: LucideIcon
  place: PlaceTarget
  field?: {
    label: string
    kind?: 'text' | 'message' | 'number' | 'emoji'
    initial?: string
    choices?: readonly { value: string; label: string }[]
    hint?: string
    max?: number
    allowEmpty?: boolean
  }
  submitLabel: string
  inspect(value: string): {
    problem: string | null
    unavailable?: boolean
    until?: number
    confirm?: string
  }
  run(value: string, confirmed?: boolean): Promise<HereResult>
}

export interface HereResult {
  message: string
  jump?: () => void | Promise<void>
  share?: string
  opened?: true
}
