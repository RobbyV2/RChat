'use client'

import { Check, FileUp, Palette, Trash2 } from 'lucide-react'
import { useRef, useState, useSyncExternalStore } from 'react'
import type { Theme } from '../lib/types'
import {
  getActiveThemeId,
  getThemes,
  installTheme,
  removeTheme,
  setActiveTheme,
  subscribeThemes,
} from '../lib/theme/library'
import { parseVsCodeTheme, type ImportedTheme } from '../lib/theme/vscode'
import { Button } from './controls'
import { Row, Stack, Surface } from './layout'
import { SettingNotes } from './settings_fields'
import { notAName } from '../lib/label'

const EMPTY: ImportedTheme[] = []
const MAX_THEME_BYTES = 1_000_000

function themesSnapshot() {
  return getThemes()
}

function themesServerSnapshot() {
  return EMPTY
}

export function ThemeLibrary({
  mode,
  onModeChange,
}: {
  mode: Theme
  onModeChange: (mode: Exclude<Theme, 'black'>) => void
}) {
  const input = useRef<HTMLInputElement>(null)
  const [message, setMessage] = useState<string | null>(null)
  const themes = useSyncExternalStore(subscribeThemes, themesSnapshot, themesServerSnapshot)
  const active = getActiveThemeId()

  const importFile = async (file: File | undefined) => {
    if (!file) return
    try {
      if (file.size > MAX_THEME_BYTES)
        throw new Error('That theme file is too large. Choose a file under 1 MB.')
      const installed = installTheme(parseVsCodeTheme(await file.text(), file.name))
      setMessage(`Imported “${installed.label}”.`)
    } catch (error) {
      setMessage(error instanceof Error ? error.message : 'That theme could not be imported.')
    }
    if (input.current) input.current.value = ''
  }

  const useTheme = (theme: ImportedTheme) => {
    const target = theme.appearance
    if (mode !== target) onModeChange(target)
    setActiveTheme(theme.id, target)
    setMessage(`Using “${theme.label}”.`)
  }

  return (
    <SettingNotes gap="lg">
      <Surface pad="md" tone="low" radius="lg" border>
        <Stack gap="sm">
          <Row gap="sm" align="start" justify="between" wrap>
            <Row gap="sm" align="start">
              <Palette size={18} aria-hidden className="shrink-0 text-primary" />
              <Stack gap="2xs">
                <p className="text-sm font-medium text-on-surface">VS Code themes</p>
                <p className="text-xs text-on-surface-variant">
                  Import a .json or .jsonc theme file. It stays on this device and never sends the
                  file anywhere.
                </p>
              </Stack>
            </Row>
            <Button
              icon={FileUp}
              variant="tonal"
              onClick={() => input.current?.click()}
              title="Import a VS Code theme file"
            >
              Import theme
            </Button>
            <input
              ref={input}
              type="file"
              accept=".json,.jsonc,application/json,text/plain"
              className="sr-only"
              onChange={event => void importFile(event.target.files?.[0])}
            />
          </Row>
          {message && (
            <p role="status" className="text-xs text-on-surface-variant">
              {message}
            </p>
          )}
        </Stack>
      </Surface>
      {themes.length > 0 && (
        <Stack gap="sm" aria-label="Installed VS Code themes">
          {themes.map(theme => {
            const compatible = theme.appearance === (mode === 'light' ? 'light' : 'dark')
            const selected = active === theme.id && compatible
            return (
              <Surface key={theme.id} pad="md" tone="low" radius="lg" border>
                <Row gap="md" align="center" justify="between" wrap>
                  <Row gap="sm" align="center" place="min-w-0">
                    <span
                      aria-hidden
                      className="h-10 w-10 shrink-0 rounded-lg edge-outline"
                      style={{
                        backgroundColor: theme.colors['--color-surface'],
                        borderColor: theme.colors['--color-outline'],
                        color: theme.colors['--color-primary'],
                      }}
                    >
                      <span className="block h-2 w-2 translate-x-2 translate-y-2 rounded-full bg-current" />
                    </span>
                    <Stack gap="2xs" place="min-w-0">
                      <p className="truncate text-sm font-medium text-on-surface">{theme.label}</p>
                      <p className="text-xs text-on-surface-variant">
                        {theme.appearance === 'light' ? 'Light' : 'Dark'} theme
                        {!compatible && ' · switches appearance when used'}
                      </p>
                    </Stack>
                  </Row>
                  <Row gap="xs" wrap>
                    {selected ? (
                      <Button icon={Check} variant="tonal" disabled>
                        In use
                      </Button>
                    ) : (
                      <Button variant="tonal" onClick={() => useTheme(theme)}>
                        Use theme
                      </Button>
                    )}
                    <Button
                      icon={Trash2}
                      variant="text"
                      title={notAName(`Remove ${theme.label}`)}
                      label={notAName(`Remove ${theme.label}`)}
                      onClick={() => {
                        removeTheme(theme.id, mode)
                        setMessage(`Removed “${theme.label}”.`)
                      }}
                    >
                      Remove
                    </Button>
                  </Row>
                </Row>
              </Surface>
            )
          })}
          {active && (
            <Button
              variant="text"
              align="start"
              onClick={() => {
                setActiveTheme(null, mode)
                setMessage('Using the built-in theme.')
              }}
            >
              Use the built-in theme
            </Button>
          )}
        </Stack>
      )}
    </SettingNotes>
  )
}
