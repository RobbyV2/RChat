'use client'

import { useId, useRef, useSyncExternalStore } from 'react'
import { Clipboard } from 'lucide-react'
import type { ClipboardDesk, ClipboardQuestion } from '../lib/plugins/clipboard'
import type { ServicePackage } from '../lib/plugins/package'
import { Button, IconButton, SwitchRow } from './controls'
import { Row, Stack } from './layout'
import { PluginOrigin } from './plugin_permissions'
import { protectedPrompts } from './protected_prompt'
import { TopDialog } from './ui'

const questions = {
  read: {
    title: 'Let this plugin read your clipboard?',
    detail: 'It can read what you copied when you click it during this session.',
    action: 'Allow on click',
  },
  watch: {
    title: 'Let this plugin see each paste?',
    detail:
      'It can see what you paste into its area while you use this tab. It can also read your clipboard when you click it.',
    action: 'Allow pastes',
  },
  files: {
    title: 'Include the files you paste?',
    detail: 'It can read file names and contents. Your browser keeps the paths private.',
    action: 'Include files',
  },
}

function ClipboardReview({ q }: { q: ClipboardQuestion }) {
  const title = useId()
  const cancel = useRef<HTMLButtonElement>(null)
  const text = questions[q.access]
  return (
    <TopDialog onTop labelledBy={title} onCancel={q.cancel} initialFocus={cancel}>
      <Stack gap="lg" place="min-h-0">
        <h2 id={title} className="text-lg font-medium">
          {text.title}
        </h2>
        <Stack gap="md" place="min-h-0 overflow-y-auto overscroll-contain">
          <PluginOrigin plugin={q.plugin} />
          <p>{text.detail}</p>
          {q.egress && (
            <p className="font-medium">
              This plugin or one it uses can send what it reads to other sites or people.
            </p>
          )}
          <p className="text-sm text-on-surface-variant">
            Copied text can include passwords and private links. You can pause access in Plugins.
          </p>
        </Stack>
        <Row gap="sm" justify="end" wrap place="shrink-0">
          <Button ref={cancel} size="md" onClick={q.cancel}>
            Not now
          </Button>
          <Button
            size="md"
            variant="filled"
            onClick={event => {
              if (event.nativeEvent.isTrusted) q.accept([])
            }}
          >
            {text.action}
          </Button>
        </Row>
      </Stack>
    </TopDialog>
  )
}

export function clipboardReviewScreen(styles: readonly CSSStyleSheet[]) {
  const { Screen, present, dispose } = protectedPrompts<ClipboardQuestion>(styles)
  return {
    present,
    dispose,
    Dialog() {
      return <Screen>{q => <ClipboardReview key={q.id} q={q} />}</Screen>
    },
  }
}

export function ClipboardIndicator({ desk, open }: { desk: ClipboardDesk; open(): void }) {
  const status = useSyncExternalStore(desk.subscribe, desk.snapshot, desk.snapshot)
  if (!status.watching.length) return null
  return <IconButton icon={Clipboard} label="A plugin can read your clipboard" onClick={open} />
}

export function PauseClipboard({ desk, plugin }: { desk: ClipboardDesk; plugin?: ServicePackage }) {
  const status = useSyncExternalStore(desk.subscribe, desk.snapshot, desk.snapshot)
  const paused = plugin ? status.pausedPlugins.includes(plugin.id) : status.paused
  const hintId = useId()
  return (
    <SwitchRow
      label={plugin ? 'Pause clipboard' : 'Pause clipboard plugins'}
      hint={
        plugin && status.paused
          ? 'All clipboard plugins are paused.'
          : 'Stops clipboard access immediately. Resume and reopen the plugin to use it again.'
      }
      hintId={hintId}
      disabled={!!plugin && status.paused}
      checked={paused || status.paused}
      onClick={event => {
        if (event.nativeEvent.isTrusted) desk.pause(!paused, plugin)
      }}
    />
  )
}
