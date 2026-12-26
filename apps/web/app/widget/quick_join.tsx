'use client'

import { useEffect, useState } from 'react'
import type { WidgetConnection } from '../lib/widget_connection'
import type { WidgetRoom } from '../lib/widgets'
import type { OnboardingConfig, ServerOnboarding } from '../lib/api/gen'
import {
  joinAnswers,
  type Answers,
  type Application,
  type QuickAnswers,
} from '../lib/onboarding_steps'
import { openRoomJoin } from '../lib/widget_join'
import { invitePath } from '../lib/invite'
import { Button, CheckRow } from '../components/controls'
import { Row, Stack, Surface } from '../components/layout'
import { useAction } from '../components/loaded'
import { FieldError, Masked } from '../components/ui'
import { JoinQuestions, JoinRules } from '../components/onboarding_join/steps'
import { JoinApplication } from '../components/onboarding_join/application'

export function InlineJoin({
  config,
  peer,
  name,
  cancel,
  join,
}: {
  config: OnboardingConfig
  peer: boolean
  name: string
  cancel: () => void
  join: (steps: QuickAnswers) => Promise<void>
}) {
  const [picks, change] = useState<Answers>({})
  const [draft, setDraft] = useState<Application>({})
  const [agree, check] = useState(false)
  const { busy, error, run } = useAction()
  const steps = joinAnswers(config, agree, picks, draft)
  return (
    <Stack gap="md" data-widget-steps>
      <p className="text-sm font-medium">
        {peer ? (
          'Join with your P2P identity'
        ) : (
          <>
            Join <Masked text={name} />
          </>
        )}
      </p>
      <JoinRules config={config} />
      {!!config.rules?.items?.length && (
        <CheckRow
          label="I've read the rules and agree"
          checked={agree}
          onChange={check}
          disabled={busy}
        />
      )}
      <JoinQuestions config={config} picks={picks} onChange={change} disabled={busy} />
      <JoinApplication
        prompts={config.application ?? []}
        draft={draft}
        change={setDraft}
        disabled={busy}
      />
      <FieldError message={error} />
      <Row gap="sm" wrap>
        <Button disabled={busy} onClick={cancel}>
          Cancel
        </Button>
        <Button
          variant="filled"
          disabled={!steps}
          busy={busy}
          onClick={() => {
            if (steps) void run(() => join(steps))
          }}
        >
          {peer ? 'Finish joining in the app' : 'Join server'}
        </Button>
      </Row>
    </Stack>
  )
}

export function WidgetJoin({ client, room }: { client: WidgetConnection; room: WidgetRoom }) {
  if (client.hideSend || client.mode !== 'public_chat') return null
  if (client.ofRoom) {
    return room.onboarding ? (
      <JoinBar peer={room.onboarding} client={client} server={room.server} />
    ) : null
  }
  return client.account && room.quick_join ? (
    <JoinBar client={client} account={client.account} server={room.server} />
  ) : null
}

function JoinBar({
  client,
  server,
  account,
  peer,
}: {
  client: WidgetConnection
  server: string
  account?: string
  peer?: NonNullable<WidgetRoom['onboarding']>
}) {
  const [setup, loaded] = useState<ServerOnboarding | null>(null)
  const [open, show] = useState(false)
  const [result, joined] = useState<'pending' | 'in' | null>(null)
  const participate = client.room?.participate
  useEffect(() => {
    if (!account) return
    // A moderator may let this viewer in, or they may finish joining in the app.
    let current: AbortController | undefined
    const refresh = () => {
      if (document.hidden) return
      current?.abort()
      const request = new AbortController()
      current = request
      void client.quickSetup(server, request.signal).then(
        next => {
          if (!request.signal.aborted) loaded(next)
        },
        () => {}
      )
    }
    refresh()
    document.addEventListener('visibilitychange', refresh)
    return () => {
      current?.abort()
      document.removeEventListener('visibilitychange', refresh)
    }
  }, [account, client, server, participate])
  if (!peer && !setup) return null
  if (setup?.me?.state === 'in' && result !== 'in') return null
  const state = result ?? setup?.me?.state
  const submit = async (steps: QuickAnswers) => {
    if (peer) {
      openRoomJoin(server, peer, steps)
      show(false)
    } else if (account) {
      const gate = await client.quickJoin(server, account, steps)
      joined(gate === 'in' ? 'in' : 'pending')
    }
  }
  return (
    <Surface
      tone="plain"
      radius="none"
      border="bottom"
      pad="sm"
      inset="bar"
      place={open ? 'min-h-0 max-h-full overflow-y-auto overscroll-contain' : 'shrink-0'}
    >
      {state === 'in' ? (
        <p className="text-sm" role="status">
          Joined <Masked text={server} />.
        </p>
      ) : state ? (
        <Button
          place="self-start"
          onClick={() => window.open(invitePath(server), '_blank', 'noopener,noreferrer')}
        >
          Finish joining in the app
        </Button>
      ) : open ? (
        <InlineJoin
          key={setup?.version}
          peer={!!peer}
          config={peer ?? (setup?.enabled ? setup.config : {})}
          name={server}
          cancel={() => show(false)}
          join={submit}
        />
      ) : (
        <Button place="self-start" onClick={() => show(true)}>
          Quick join
        </Button>
      )}
    </Surface>
  )
}
