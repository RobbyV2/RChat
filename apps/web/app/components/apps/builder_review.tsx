import { useLayoutEffect, useRef } from 'react'
import { ruleChoices } from '../../lib/apps/builder_rules'
import type { AppDefinition } from '../../lib/apps/installed'
import type { Migration } from '../../lib/apps/client'
import { AppByline } from '../app_preview'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Masked } from '../ui'
import { appFocus } from './view_layout'

function Permission({ rule }: { rule: string }) {
  const preset = ruleChoices.find(([source]) => source === rule)
  return preset ? (
    <>{preset[1]}</>
  ) : (
    <code>
      <Masked text={rule} />
    </code>
  )
}

// The editor only hands the reviewed definition to its host. No async import,
// paste, template selection or sample interaction can invoke the save handler.
export function BuilderReview({
  app,
  initial,
  changes,
  migration,
  busy,
  error,
  back,
  save,
}: {
  app: AppDefinition
  initial?: AppDefinition
  changes: string[]
  migration?: Migration
  busy: boolean
  error: string | null
  back: () => void
  save: () => void
}) {
  const heading = useRef<HTMLHeadingElement>(null)
  useLayoutEffect(() => {
    heading.current?.focus()
  }, [])
  return (
    <Stack as="section" gap="md" look="wrap-anywhere">
      <h3 ref={heading} tabIndex={-1} className={`text-lg font-medium ${appFocus}`}>
        {initial ? 'Review update' : 'Review installation'}
      </h3>
      <Stack gap="xs">
        <strong>
          <Masked text={app.name} /> · {initial && initial.version + ' → '}
          {app.version}
        </strong>
        <AppByline author={app.author.name} />
        {app.description && (
          <p>
            <Masked text={app.description} />
          </p>
        )}
      </Stack>
      <p>
        This app stores records on this server. Sample records and preview input stay on this
        device.
      </p>
      {migration && (
        <Surface pad="md" gap="xs" tone="low" border>
          <strong>Impact on stored records</strong>
          <p>Records receiving defaults · {migration.default_records}</p>
          <p>New indexes · {migration.new_indexes}</p>
          {!!migration.changes.length && (
            <p>
              Changed fields and rules · <Masked text={migration.changes.join(', ')} />
            </p>
          )}
          {!!migration.risks.length && (
            <p>
              Saving approves changes to <Masked text={migration.risks.join(', ')} />.
            </p>
          )}
        </Surface>
      )}
      {app.requires?.plugin && (
        <p>
          {app.requires.plugin.optional ? 'Optional plugin' : 'Required plugin'} ·{' '}
          <Masked text={app.requires.plugin.id} /> {app.requires.plugin.version} ·{' '}
          <Masked text={app.requires.plugin.reason} />
        </p>
      )}
      {app.actions?.map(action => (
        <Surface key={action.name} pad="md" gap="xs" tone="low" border>
          <strong>
            Action · <Masked text={action.label} />
          </strong>
          <p>
            Runs isolated WebAssembly with the caller’s access. Allowed for{' '}
            <Permission rule={action.rule} />.
          </p>
          {!!action.on?.length && <p>Runs automatically on {action.on.join(', ')}.</p>}
          {!!action.creates?.length && <p>Can create in {action.creates.join(', ')}.</p>}
          {!!action.mutate?.length && <p>Can {action.mutate.join(' or ')} records.</p>}
        </Surface>
      ))}
      {app.links?.map(link => (
        <Surface key={link.name} pad="md" gap="xs" tone="low" border>
          <strong>App link · {link.name}</strong>
          {link.sends.map(send => (
            <p key={send.collection}>
              Can send {send.fields.join(', ')} from {send.collection} after both owners agree.
            </p>
          ))}
          {link.accepts.map(receive => (
            <p key={receive.collection}>
              Can receive {receive.fields.join(', ')} into {receive.into}.
            </p>
          ))}
        </Surface>
      ))}
      {!!changes.length && (
        <Surface pad="md" gap="sm" tone="low" border>
          <strong>These permission changes may affect access to existing records.</strong>
          {changes.map((line, i) => (
            <code key={i}>
              <Masked text={line} />
            </code>
          ))}
        </Surface>
      )}
      {app.roles?.map(role => (
        <p key={role.name}>
          Role <Masked text={role.label} /> ({role.name}) · {role.bind ?? 'none'}
        </p>
      ))}
      {app.privileges?.map(privilege => (
        <p key={privilege.name}>
          Record privilege · <Masked text={privilege.label ?? privilege.name} /> ({privilege.name})
        </p>
      ))}
      {app.collections.map(c => (
        <Surface key={c.name} pad="md" gap="xs" border tone="low">
          <strong>
            <Masked text={c.label || c.name} /> · {c.fields.length} fields
          </strong>
          <p>
            Read · <Permission rule={c.see} />
          </p>
          <p>
            Create · <Permission rule={c.create} />
          </p>
          <p>
            Delete · <Permission rule={c.delete} />
          </p>
          {c.prune && c.prune.keep !== 'all' && (
            <p>
              Automatically deletes records permanently · <Masked text={JSON.stringify(c.prune)} />
            </p>
          )}
          {c.emits?.map((event, index) => (
            <p key={index}>
              On {event.on.join(', ')} ·{' '}
              {event.action ? 'run ' + event.action : 'send to ' + event.link}
            </p>
          ))}
          {c.thread && (
            <p>
              Reply · <Permission rule={c.thread.reply} />
            </p>
          )}
          {!c.update.length && <p>Edit · Nobody</p>}
          {c.update.map((g, i) => (
            <p key={i}>
              Edit {g.fields === '*' ? 'all fields' : g.fields.join(', ')} ·{' '}
              <Permission rule={g.rule} />
            </p>
          ))}
          {c.see_fields?.map((g, i) => (
            <p key={i}>
              See {g.fields === '*' ? 'all fields' : g.fields.join(', ')} ·{' '}
              <Permission rule={g.rule} />
            </p>
          ))}
        </Surface>
      ))}
      {app.signals?.map(signal => (
        <Surface key={signal.name} pad="md" gap="xs" border tone="low">
          <strong>Live signal · {signal.name}</strong>
          <p>
            Send · <Permission rule={signal.send} />
          </p>
          <p>
            Receive · <Permission rule={signal.receive} />
          </p>
        </Surface>
      ))}
      {error && (
        <p role="alert" className="text-error">
          <Masked text={error} />
        </p>
      )}
      <Row gap="sm" wrap justify="end">
        <Button size="md" disabled={busy} onClick={back}>
          Back to editor
        </Button>
        <Button size="md" variant="filled" busy={busy} onClick={save}>
          {initial ? 'Save update' : 'Install app'}
        </Button>
      </Row>
    </Stack>
  )
}
