// Component names are part of hosted posts and signed peer presses.
export const ENTER = 'giveaway_enter'
export const LEAVE = 'giveaway_leave'
export const END = 'giveaway_end'
export const REROLL = 'giveaway_reroll'

export interface Giveaway {
  ends_at: number
  count: number
  entered: boolean
  closed: boolean
  round: number
  seed?: string | null
  winners: string[]
}

export const giveawayButtons = [
  [
    { type: 'button', cid: ENTER, label: 'Enter', style: 'primary', do: 'run' },
    { type: 'button', cid: LEAVE, label: 'Leave', style: 'plain', do: 'run' },
  ],
]
