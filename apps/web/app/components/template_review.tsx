'use client'

import { useId, useRef } from 'react'
import type { TemplateQuestion } from '../lib/apps/app_template'
import { Button } from './controls'
import { Row, Stack } from './layout'
import { protectedPrompts } from './protected_prompt'
import { Masked, TopDialog } from './ui'

function Review({ question: q }: { question: TemplateQuestion }) {
  const title = useId()
  const cancel = useRef<HTMLButtonElement>(null)
  const first = q.fingerprint && !q.known
  return (
    <TopDialog onTop labelledBy={title} onCancel={q.cancel} initialFocus={cancel}>
      <Stack gap="lg" place="min-h-0">
        <h2 id={title} className="text-lg font-medium">
          Open this template?
        </h2>
        <Stack gap="md" place="min-h-0 overflow-y-auto overscroll-contain">
          <Stack gap="2xs">
            <p className="break-words font-medium">
              <bdi>
                <Masked text={q.name} />
              </bdi>{' '}
              by{' '}
              <bdi>
                <Masked text={q.author} />
              </bdi>
            </p>
            <p className="break-all text-sm text-on-surface-variant">
              {q.app} · {q.version}
            </p>
          </Stack>
          {q.fingerprint ? (
            <Stack gap="xs">
              <p>
                {q.known
                  ? 'The signature matches the key saved on this device.'
                  : 'New author key. Check this fingerprint with the author before saving it.'}
              </p>
              <code className="break-all select-text text-sm" dir="ltr">
                {q.fingerprint}
              </code>
            </Stack>
          ) : (
            <p>Unsigned template. Anyone could have used this author name.</p>
          )}
          <p>This preview stays on your device. It can open forms and show what you type.</p>
          {!!q.aliases.length && (
            <p className="break-words">
              While loaded, these commands open the template here instead of sending a message.{' '}
              <bdi dir="ltr">{q.aliases.map(name => '/' + name).join(', ')}</bdi>
            </p>
          )}
        </Stack>
        <Row gap="sm" justify="end" wrap place="shrink-0">
          <Button ref={cancel} size="md" onClick={q.cancel}>
            Cancel
          </Button>
          <Button
            size="md"
            variant="filled"
            onClick={event => {
              if (event.nativeEvent.isTrusted) q.accept([])
            }}
          >
            {first ? 'Save key and open' : 'Open preview'}
          </Button>
        </Row>
      </Stack>
    </TopDialog>
  )
}

export function templateReviewScreen(styles: readonly CSSStyleSheet[]) {
  const { Screen, present, dispose } = protectedPrompts<TemplateQuestion>(styles)
  return {
    present,
    dispose,
    Dialog() {
      return <Screen>{q => <Review key={q.id} question={q} />}</Screen>
    },
  }
}
