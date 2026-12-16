'use client'

import {
  createContext,
  useContext,
  useLayoutEffect,
  useState,
  type ReactNode,
  type RefObject,
} from 'react'
import { registerFxActions } from '../../lib/actions/fx'
import { bindFxCommands } from '../../lib/fx/commands'
import type { FxAccount } from '../../lib/fx/account'
import { Stack } from '../layout'
import { Dialog } from '../ui'
import { Credits, type ProjectCredit } from './credits'
import { useFx } from './fx_layer'
import { FxSettings } from './fx_settings'
import { StyleSettings } from './style_settings'
import './party.css'

interface Controls {
  owner: FxAccount
  enter: ReturnType<typeof registerFxActions>['enter']
  logoClick(): void
  ownAvatarClick(node: HTMLElement): void
}

const Shell = createContext<Controls | null>(null)
export const useFunCommands = () => useContext(Shell)

// Bind only inside a live FxProvider. The app frame supplies its existing root so
// rotations need no wrapper or layout changes. A session owns its dialogs too. `openSettings`
// takes the place of the shell's own settings dialog where the frame has a settings page.
export function FxShell({
  root,
  projects,
  openSettings,
  children,
}: {
  root: RefObject<HTMLElement | null>
  projects: readonly ProjectCredit[]
  openSettings?: () => void
  children: ReactNode
}) {
  const fx = useFx()
  const tab = fx?.tab
  const profile = fx?.profile
  const [controls, setControls] = useState<Controls | null>(null)
  const [dialog, show] = useState<'credits' | 'settings' | null>(null)
  useLayoutEffect(() => {
    if (!tab || !profile || !root.current || tab.scope()?.profile !== profile) return
    const commands = bindFxCommands(tab, root.current, () => show('credits'))
    const actions = registerFxActions(tab, commands, openSettings ?? (() => show('settings')))
    setControls({
      owner: profile,
      enter: actions.enter,
      logoClick: commands.logoClick,
      ownAvatarClick: commands.ownAvatarClick,
    })
    return () => {
      actions.dispose()
      commands.dispose()
      show(null)
      setControls(null)
    }
  }, [tab, profile, root, openSettings])
  const bound = controls?.owner === profile ? controls : null
  const close = () => show(null)
  return (
    <Shell.Provider value={bound}>
      {children}
      {bound && dialog === 'credits' && <Credits projects={projects} close={close} />}
      {bound && dialog === 'settings' && (
        <Dialog title="Fun effects" onClose={close}>
          <Stack gap="lg">
            <FxSettings />
            <StyleSettings />
          </Stack>
        </Dialog>
      )}
    </Shell.Provider>
  )
}
