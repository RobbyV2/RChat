// What the app's actions do when their keys are pressed: the screen that can do one registers
// how, and the latest registration wins until it goes away.

import { APP_ACTIONS, type AppAction } from './keybinds'
import { pressStarts, typingKey, type Bind, type KeyPress } from './voice_input'

// What a key does; false when it does nothing now, so the key goes on to the page.
type Run = () => boolean | void

const handlers = new Map<AppAction, Run[]>()

// Registers `run` for `action`; the returned function takes it back.
export const onKeyAction = (action: AppAction, run: Run) => {
  const list = [...(handlers.get(action) ?? []), run]
  handlers.set(action, list)
  return () => {
    const now = handlers.get(action) ?? []
    handlers.set(
      action,
      now.filter(r => r !== run)
    )
  }
}

// What `action` does now, or null when no screen does it.
export const keyActionRun = (action: AppAction): Run | null => handlers.get(action)?.at(-1) ?? null

// The action a key press asks for among `binds`. `typing`: a text field has the focus, so a key
// that types stays typing.
export const appActionOf = (
  binds: Readonly<Record<AppAction, readonly Bind[]>>,
  e: KeyPress,
  typing: boolean
): AppAction | null =>
  APP_ACTIONS.find(action =>
    binds[action].some(bind => pressStarts(bind, e) && !(typing && typingKey(bind)))
  ) ?? null
