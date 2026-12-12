'use client'

import { useId, useRef, useState, useSyncExternalStore } from 'react'
import type { AppQuestion, Change, SurfaceControls } from '../lib/apps/surface_session'
import { personCalled } from '../lib/names'
import { Button } from './controls'
import { Row, Stack, Surface } from './layout'
import { Name } from './name'
import { protectedPrompts } from './protected_prompt'
import { FieldError, Masked, TopDialog } from './ui'

const verb: Record<Change['op'], string> = {
  create: 'Add record',
  update: 'Save changes',
  delete: 'Delete record',
  signal: 'Send signal',
  run: 'Run action',
  grant: 'Grant access',
  revoke: 'Revoke access',
  share: 'Create share link',
}

function ChangeDetails({ change }: { change: Change }) {
  const fields = 'values' in change ? change.values : change.op === 'run' ? change.args : null
  return (
    <Stack gap="xs">
      {change.op === 'run' && (
        <p className="break-all">
          Action <bdi>{change.action}</bdi>
        </p>
      )}
      {'record' in change && change.record && (
        <p className="break-all">
          Record <bdi>{change.record}</bdi>
        </p>
      )}
      {'who' in change && <Name of={personCalled(change.who)} />}
      {'privilege' in change && (
        <p className="break-all">
          Access <bdi>{change.privilege}</bdi>
        </p>
      )}
      {fields &&
        Object.entries(fields).map(([key, value]) => (
          <Stack key={key} gap="2xs">
            <p className="break-all text-sm text-on-surface-variant">{key}</p>
            <p dir="auto" className="whitespace-pre-wrap break-words">
              <Masked text={value} />
            </p>
          </Stack>
        ))}
    </Stack>
  )
}

function Permission({ q }: { q: AppQuestion }) {
  const heading = useId()
  const cancel = useRef<HTMLButtonElement>(null)
  const dangerous = q.change?.op === 'delete' || q.change?.op === 'revoke'
  const action = q.change ? verb[q.change.op] : 'Allow reading'
  return (
    <TopDialog wide onTop labelledBy={heading} initialFocus={cancel} onCancel={q.cancel}>
      <Stack gap="lg" place="min-h-0">
        <h2 id={heading} className="text-lg font-medium">
          {q.change ? action + '?' : 'Let this plugin read the app?'}
        </h2>
        <Stack gap="md" place="min-h-0 overflow-y-auto overscroll-contain">
          <p className="break-words">
            <bdi>
              <Masked text={q.plugin.name} />
            </bdi>{' '}
            is asking for access to{' '}
            <bdi>
              <Masked text={q.app} />
            </bdi>
            .
          </p>
          <p className="break-all text-sm text-on-surface-variant">
            {q.plugin.id} · {q.plugin.version} · {q.plugin.signer?.fingerprint ?? 'Unsigned'}
          </p>
          {q.change ? (
            <>
              <ChangeDetails change={q.change} />
              {q.effects.map((effect, index) => (
                <p key={index} dir="auto" className="break-words">
                  <Masked text={effect} />
                </p>
              ))}
              {q.posts.map((post, index) => (
                <Surface key={index} gap="xs" pad="md" tone="low">
                  <p className="break-all text-sm">
                    Post as you in <bdi>{post.channel}</bdi>
                  </p>
                  <p dir="auto" className="whitespace-pre-wrap break-words">
                    <Masked text={post.text} />
                  </p>
                </Surface>
              ))}
            </>
          ) : (
            <>
              <p>It can read what you see here until you close the app or stop access.</p>
              {q.egress && (
                <p className="font-medium">
                  This plugin or one it uses can send what it reads to other sites or people.
                </p>
              )}
              {q.mayRequestEgress && (
                <p>Connected plugins can ask to send data to other sites or people.</p>
              )}
              <p>It needs your permission again to make changes as you.</p>
            </>
          )}
        </Stack>
        <Row gap="sm" justify="end" wrap place="shrink-0">
          <Button ref={cancel} size="md" onClick={q.cancel}>
            Not now
          </Button>
          <Button
            size="md"
            variant={dangerous ? 'filled-danger' : 'filled'}
            onClick={e => {
              if (e.nativeEvent.isTrusted) q.accept([])
            }}
          >
            {action}
          </Button>
        </Row>
      </Stack>
    </TopDialog>
  )
}

export function appAccessScreen(styles: readonly CSSStyleSheet[]) {
  const { Screen, present, dispose } = protectedPrompts<AppQuestion>(styles)
  return {
    present,
    dispose,
    Dialog() {
      return <Screen>{q => <Permission key={q.id} q={q} />}</Screen>
    },
  }
}

export function AppSurfaceAccess({ controls }: { controls: SurfaceControls }) {
  const status = useSyncExternalStore(controls.subscribe, controls.snapshot, controls.snapshot)
  const [failed, setFailed] = useState(false)
  if (status.status === 'closed') return null
  const { changes } = status
  return (
    <Surface as="section" pad="md" gap="sm" tone="base" aria-label="Plugin access">
      <p role="status" className="break-words text-sm">
        <bdi>
          <Masked text={controls.plugin.name} />
        </bdi>{' '}
        {status.status === 'reading'
          ? 'can read this app.'
          : changes === 0
            ? 'can make changes as you.'
            : `made ${changes} ${changes === 1 ? 'change' : 'changes'} as you.`}
      </p>
      <Row gap="sm" wrap>
        {status.status === 'reading' && (
          <Button
            variant="tonal"
            size="md"
            onClick={event => {
              if (event.nativeEvent.isTrusted) controls.allow()
            }}
          >
            Let it make changes
          </Button>
        )}
        {status.canUndo && (
          <Button
            size="md"
            onClick={async event => {
              if (event.nativeEvent.isTrusted) setFailed(!(await controls.undo()))
            }}
          >
            Undo last
          </Button>
        )}
        <Button size="md" onClick={controls.stop}>
          Stop access
        </Button>
      </Row>
      {failed && <FieldError message="Could not undo this change. Check the record." />}
    </Surface>
  )
}
