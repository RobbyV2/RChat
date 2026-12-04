// The key shown beside an action of the menus and the palette: the first key a person bound to
// it, or the fixed shortcut that runs it. Both come from the tables of keys, so a changed key shows.

import { micGate } from './mic_gate'
import { SHORTCUTS, shortcutLabel } from './shortcuts'
import { bindLabel, type Binds, type KeyAction } from './voice_input'

// The menu and palette actions that bindable keys run.
const BOUND: Partial<Record<KeyAction, readonly string[]>> = {
  accounts: ['switch_account'],
  railHome: ['home'],
  toggleMute: ['mute_mic'],
  toggleDeafen: ['deafen'],
  disconnect: ['leave_voice', 'hangup'],
}

export const keyHintOf = (
  id: string,
  binds: Binds = micGate.settings().binds
): string | undefined => {
  const bound = (Object.keys(BOUND) as KeyAction[]).find(a => BOUND[a]?.includes(id))
  if (bound !== undefined) {
    const first = binds[bound][0]
    return first ? bindLabel(first) : undefined
  }
  const fixed = SHORTCUTS.find(sc => sc.acts?.includes(id))
  return fixed ? shortcutLabel(fixed.keys) : undefined
}
