'use client'

import { useMemo, useState, type ReactNode } from 'react'
import { ArrowDown, ArrowUp, Pencil, Plus, Trash2 } from 'lucide-react'
import { useAccount } from '../../lib/client/react'
import { classify, isPeer, type Letter } from '../../lib/inbox/mailbox'
import { folderName, putRule, sameRule, type Preferences, type Rule } from '../../lib/inbox/prefs'
import { ACTIONS, LIMITS, newRule, parseRule, validName, writeRule } from '../../lib/inbox/program'
import { Button, CheckRow, IconButton, ListRow, SwitchRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { useLive } from '../../lib/place/react'
import { NameInput } from '../name'
import { Chips, fieldCls } from '../ui'
import { CodeEditor, ListEditor, move, needsReview } from './editor'
import { Hint, InboxDialog, LocalText, Place, SaveError, Sender } from './shared'

export const freshRule = (from?: Letter): Rule => {
  const program = newRule()
  if (from) {
    const peer = isPeer(from.entry)
    const value = peer ? (from.entry.peerSender ?? '') : from.entry.actor.username
    program.conditions = [
      { field: 'source', not: false, values: [peer ? 'peer' : 'hosted'] },
      { field: peer ? 'peer' : 'username', not: false, values: [value] },
    ]
  }
  return { id: '', name: '', enabled: true, code: writeRule(program) }
}

function Preview({ letters, prefs, rule }: { letters: Letter[]; prefs: Preferences; rule: Rule }) {
  const hits = useMemo(() => {
    const visible = new Set(letters.filter(l => l.facts).map(l => l.entry.key))
    const rules = putRule(prefs.rules, { ...rule, enabled: true })
    const preview = classify(
      letters.map(l => l.entry),
      { ...prefs, rules },
      e => visible.has(e.key)
    )
    return preview.filter(l => l.applied.includes(rule.id))
  }, [letters, prefs, rule])
  return (
    <Surface pad="md" gap="sm" tone="base" radius="lg">
      <h3 className="text-sm font-medium" aria-live="polite">
        Preview · {hits.length} of {letters.length} loaded
      </h3>
      <Hint>
        Shows the result with this rule enabled, including other rules and manual moves. No actions
        run.
      </Hint>
      {hits.slice(0, 3).map(l => (
        <Stack key={l.entry.key} gap="2xs">
          <Row gap="xs" look="text-sm">
            <Sender entry={l.entry} />
            <Place entry={l.entry} />
          </Row>
          <span className="text-xs text-on-surface-variant">
            <LocalText>{folderName(l.folder)}</LocalText>
            {l.star && ' · Starred'}
            {l.effects.some(effect => effect.rule.id === rule.id) && ' · Queue on new arrival'}
          </span>
        </Stack>
      ))}
    </Surface>
  )
}

function Question({
  children,
  cancel,
  confirm,
}: {
  children: ReactNode
  cancel(): void
  confirm(): void
}) {
  return (
    <Surface pad="md" tone="base" gap="sm">
      <p className="text-sm">{children}</p>
      <Row gap="sm" justify="end">
        <Button onClick={cancel}>Keep</Button>
        <Button variant="danger" onClick={confirm}>
          Discard
        </Button>
      </Row>
    </Surface>
  )
}

function RuleEditor({
  initial,
  letters,
  back,
}: {
  initial: Rule
  letters: Letter[]
  back(): void
}) {
  const { mailbox } = useAccount()
  const { prefs, error } = useLive(mailbox)
  const [name, setName] = useState(initial.name)
  const [enabled, setEnabled] = useState(initial.enabled)
  const initialRule = useMemo(() => parseRule(initial.code), [initial.code])
  const [mode, setMode] = useState<'list' | 'code'>(initialRule.ok ? 'list' : 'code')
  const [confirm, setConfirm] = useState(false)
  const [draft, setDraft] = useState(initial.code)
  const [program, setProgram] = useState(() => (initialRule.ok ? initialRule.program : newRule()))
  const code = mode === 'code' ? draft : writeRule(program)
  const result = useMemo(() => parseRule(code), [code])
  const rule = useMemo(
    () => ({ id: initial.id, name: name.trim(), enabled, code }),
    [initial.id, name, enabled, code]
  )
  const stale =
    !!initial.id &&
    !sameRule(
      prefs.rules.find(r => r.id === initial.id),
      initial
    )
  const full = !initial.id && prefs.rules.length >= LIMITS.rules
  const dirty = name !== initial.name || code !== initial.code || enabled !== initial.enabled
  const close = () => (dirty ? setConfirm(true) : back())
  const save = () => {
    if (stale || full || !validName(rule.name) || !result.ok) return
    if (mailbox.saveRule(rule, initial)) back()
  }
  return (
    <InboxDialog
      title={initial.id ? 'Edit rule' : 'New rule'}
      close={close}
      wide
      actions={
        !confirm && (
          <Row gap="sm" justify="end">
            <Button onClick={close}>Cancel</Button>
            <Button
              variant="filled"
              disabled={full || stale || !validName(rule.name) || !result.ok}
              onClick={save}
            >
              Save rule
            </Button>
          </Row>
        )
      }
    >
      {confirm ? (
        <Question cancel={() => setConfirm(false)} confirm={back}>
          Discard your changes?
        </Question>
      ) : (
        <>
          <Stack as="label" gap="xs">
            <span className="text-sm font-medium">Rule name</span>
            <NameInput
              maxLength={LIMITS.name}
              value={name}
              autoComplete="off"
              placeholder="Release updates"
              className={fieldCls}
              onChange={e => setName(e.target.value)}
            />
          </Stack>
          <Chips<'list' | 'code'>
            label="Rule editor"
            value={mode}
            options={[
              { value: 'list', label: 'Lists' },
              { value: 'code', label: 'Code' },
            ]}
            onChange={next => {
              if (next === mode) return
              if (next === 'code') setDraft(code)
              else if (result.ok) setProgram(result.program)
              else return
              setMode(next)
            }}
          />
          {mode === 'code' ? (
            <CodeEditor code={draft} invalid={!result.ok} change={setDraft} />
          ) : (
            <ListEditor program={program} change={setProgram} letters={letters} />
          )}
          {result.ok ? (
            <>
              {needsReview(result.program) && (
                <Hint>
                  New matches go to your queue for review. Sending requires your approval. You can
                  allow a limited repeat when you review a match.
                </Hint>
              )}
              <Preview letters={letters} prefs={prefs} rule={rule} />
            </>
          ) : (
            <Stack gap="xs">
              <p role="alert" className="text-sm text-error">
                {mode === 'code' && 'Line ' + result.line + '. '}
                {result.message}
              </p>
              {mode === 'code' && initialRule.ok && (
                <Button onClick={() => setMode('list')}>Discard code changes</Button>
              )}
            </Stack>
          )}
          <CheckRow label="Enable rule" checked={enabled} onChange={setEnabled} />
          <Hint>
            Your rule, including fixed replies, is saved on this device. Leave out passwords, tokens
            and private links.
          </Hint>
          {full && (
            <Hint>Remove a rule before adding another. You can save up to {LIMITS.rules}.</Hint>
          )}
          {stale ? (
            <p className="text-sm text-error" role="alert">
              This rule changed elsewhere. Reopen it before saving.
            </p>
          ) : (
            error && <SaveError />
          )}
        </>
      )}
    </InboxDialog>
  )
}

export function Rules({
  letters,
  from,
  close,
}: {
  letters: Letter[]
  from?: Letter
  close(): void
}) {
  const { mailbox } = useAccount()
  const { prefs, error } = useLive(mailbox)
  const { rules, antispam } = prefs
  const [editing, setEditing] = useState<Rule | null>(() => (from ? freshRule(from) : null))
  const [removing, setRemoving] = useState<Rule | null>(null)
  const [clearing, setClearing] = useState(false)
  const { setRules } = mailbox
  if (editing)
    return (
      <RuleEditor
        initial={editing}
        letters={letters}
        back={() => (from ? close() : setEditing(null))}
      />
    )
  return (
    <InboxDialog title="Inbox rules" close={close} wide>
      <SwitchRow
        label="Filter suspected spam"
        checked={antispam}
        hint="Move repeated messages and previews with many links to Spam. This only affects your local inbox."
        onClick={() => mailbox.setAntispam(!antispam)}
      />
      <Row gap="sm" justify="between" wrap>
        <h3 className="font-medium">Rules on this device</h3>
        <Button
          icon={Plus}
          variant="filled"
          disabled={rules.length >= LIMITS.rules}
          onClick={() => setEditing(freshRule())}
        >
          New rule
        </Button>
      </Row>
      <Hint>
        Rules run in order. Manual moves take priority. Only Keep in inbox or a manual move
        overrides Spam. Suspected spam can’t trigger actions. Changing rules or marking spam clears
        pending actions and permissions.
      </Hint>
      {!rules.length && (
        <Hint>
          Start with a sender or a phrase. Star important replies, file updates or queue a task.
        </Hint>
      )}
      {rules.map((rule, i) => {
        const parsed = parseRule(rule.code)
        return (
          <Surface key={rule.id} radius="lg" pad="sm" gap="xs" tone="base">
            <ListRow
              label={<LocalText>{rule.name}</LocalText>}
              icon={Pencil}
              onClick={() => setEditing(rule)}
              description={
                parsed.ok
                  ? parsed.program.actions.map(a => ACTIONS[a.kind]).join(' · ')
                  : 'Invalid rule'
              }
              wrap
            />
            <Row gap="xs" wrap>
              <CheckRow
                label="Enabled"
                checked={rule.enabled}
                place="mr-auto"
                onChange={enabled => setRules(putRule(rules, { ...rule, enabled }))}
              />
              <IconButton
                icon={ArrowUp}
                label="Move rule up"
                disabled={!i}
                onClick={() => setRules(move(rules, i, -1))}
              />
              <IconButton
                icon={ArrowDown}
                label="Move rule down"
                disabled={i === rules.length - 1}
                onClick={() => setRules(move(rules, i, 1))}
              />
              <IconButton
                icon={Trash2}
                label="Remove rule"
                onClick={() => {
                  setClearing(false)
                  setRemoving(rule)
                }}
              />
            </Row>
            {removing && sameRule(removing, rule) && (
              <Question
                cancel={() => setRemoving(null)}
                confirm={() => {
                  if (setRules(rules.filter(r => r.id !== rule.id))) setRemoving(null)
                }}
              >
                Discard this rule?
              </Question>
            )}
          </Surface>
        )
      })}
      <details>
        <summary className="cursor-pointer text-sm font-medium text-primary">
          Storage on this device
        </summary>
        <Stack gap="sm">
          <Hint>
            Rules, saved replies and up to {LIMITS.marks.toLocaleString()} filing choices stay in
            this browser for this account. Older choices drop off when the list fills. Signing out
            clears the queue and permissions.
          </Hint>
          {clearing ? (
            <Question
              cancel={() => setClearing(false)}
              confirm={() => {
                if (mailbox.clearLocal()) setClearing(false)
              }}
            >
              Discard all inbox rules, stars, folders, sorting, queued actions and permissions for
              this account on this device? Messages and read status stay as they are.
            </Question>
          ) : (
            <Button
              variant="danger"
              place="self-start"
              onClick={() => {
                setRemoving(null)
                setClearing(true)
              }}
            >
              Reset local inbox
            </Button>
          )}
        </Stack>
      </details>
      {error && <SaveError />}
    </InboxDialog>
  )
}
