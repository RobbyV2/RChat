'use client'

import { useEffect, useLayoutEffect, useRef } from 'react'
import { APP_ACTION_INFO, type AppAction } from '../lib/keybinds'
import { appActionOf, keyActionRun, onKeyAction } from '../lib/key_actions'
import { micGate } from '../lib/mic_gate'
import { loadVoiceInput, typesText } from '../lib/voice_keys'

const inDialog = () => document.querySelector('[role="dialog"][aria-modal="true"]') !== null

// The keys of the app's actions, for the whole page. They come before what has the focus (the
// message box, an open menu); an open dialog keeps the keys of the actions that do not work
// over it. A key whose action nothing on screen does goes on to the page.
export function useAppKeys() {
  useEffect(() => {
    loadVoiceInput()
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.repeat || micGate.recordingKeys()) return
      const action = appActionOf(micGate.settings().binds, e, typesText(e.target))
      if (action === null || (!APP_ACTION_INFO[action].inDialogs && inDialog())) return
      const run = keyActionRun(action)
      if (!run || run() === false) return
      e.preventDefault()
      e.stopPropagation()
    }
    window.addEventListener('keydown', onKey, true)
    return () => window.removeEventListener('keydown', onKey, true)
  }, [])
}

// While mounted, `run` is what the key of `action` does; null while it does nothing here.
export function useKeyAction(action: AppAction, run: (() => boolean | void) | null) {
  const latest = useRef(run)
  useLayoutEffect(() => {
    latest.current = run
  })
  const on = run !== null
  useEffect(() => (on ? onKeyAction(action, () => latest.current?.()) : undefined), [action, on])
}
