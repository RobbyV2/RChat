'use client'

import { useEffect, useLayoutEffect, useRef } from 'react'
import { APP_ACTION_INFO, APP_ACTIONS, type AppAction } from '../lib/keybinds'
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

// `useKeyAction` for several actions at once: each one `runs` has is what its key does.
export function useKeyActions(runs: Partial<Record<AppAction, (() => boolean | void) | null>>) {
  const latest = useRef(runs)
  useLayoutEffect(() => {
    latest.current = runs
  })
  const on = APP_ACTIONS.filter(a => runs[a]).join(',')
  useEffect(() => {
    const offs = (on ? (on.split(',') as AppAction[]) : []).map(a =>
      onKeyAction(a, () => latest.current[a]?.())
    )
    return () => offs.forEach(off => off())
  }, [on])
}
