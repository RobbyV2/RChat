'use client'

import { useState } from 'react'
import { ArrowDown, ArrowLeft, ArrowUp, Plus, Save, Trash2 } from 'lucide-react'
import { notAName } from '../../lib/label'
import {
  type LetterRule,
  type LetterRuleSource,
  MAX_LETTER_RULES,
  MAX_RULE_PATTERN,
  MAX_RULE_LABEL,
  moveRule,
  validPattern,
  validRule,
  yesOrNo,
} from '../../lib/letters/rules'
import { Button, CheckRow, IconButton, Select, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { FieldError } from '../ui'
import { Loaded, useAction, useRequest } from '../loaded'

export function LetterRules({ source, close }: { source: LetterRuleSource; close: () => void }) {
  const load = useRequest(source.read, [source])
  return (
    <>
      {load.status !== 'ready' && (
        <Button place="self-start" onClick={close} icon={ArrowLeft}>
          Back to letters
        </Button>
      )}
      <Loaded load={load} what="letter rules">
        {rules => <LetterRulesEditor initial={rules} save={source.save} close={close} />}
      </Loaded>
    </>
  )
}

export function LetterRulesEditor({
  initial,
  save,
  close,
  peer = false,
}: {
  initial: readonly LetterRule[]
  save: (rules: LetterRule[]) => Promise<void>
  close: () => void
  peer?: boolean
}) {
  const [rules, setRules] = useState<readonly LetterRule[]>(initial)
  const { busy, error, run } = useAction()
  const update = (index: number, change: Partial<LetterRule>) =>
    setRules(rows => rows.map((row, i) => (i === index ? { ...row, ...change } : row)))
  const valid = rules.length <= MAX_LETTER_RULES && rules.every(validRule)
  const submit = () =>
    void run(async () => {
      await save(
        rules.map(rule => ({
          ...rule,
          pattern: rule.pattern.trim(),
          label: rule.action === 'label' ? rule.label?.trim() : undefined,
        }))
      )
      close()
    })
  return (
    <Stack gap="none" place="min-w-0 min-h-0 flex-1" data-letter-rules data-letter-scroll="">
      <Surface tone="plain" pad="sm" inset="bar" radius="none">
        <Row gap="xs" justify="between" wrap>
          <Button icon={ArrowLeft} onClick={close} disabled={busy}>
            Back to letters
          </Button>
          <Button icon={Save} variant="filled" onClick={submit} busy={busy} disabled={!valid}>
            Save rules
          </Button>
        </Row>
        <FieldError message={error} />
      </Surface>
      <Surface
        pad="sm"
        tone="plain"
        gap="sm"
        place="min-h-0 flex-1 overflow-y-auto overscroll-contain"
      >
        <h2 className="font-semibold">Letter rules</h2>
        <p className="text-sm text-on-surface-variant">
          {peer
            ? 'These rules run on this identity’s device.'
            : 'These rules run on your instance and skip sealed letters.'}{' '}
          New letters and replies are checked from top to bottom. Requests stay in Requests.
        </p>
        {rules.map((rule, i) => (
          <Surface key={i} gap="sm" pad="md" radius="lg">
            <Row gap="xs" wrap>
              <Stack gap="none" place="max-w-full grow basis-28">
                <CheckRow
                  label={notAName(`Rule ${i + 1}`)}
                  checked={rule.enabled}
                  onChange={enabled => update(i, { enabled })}
                  disabled={busy}
                />
              </Stack>
              <Row gap="2xs" justify="end" wrap place="ml-auto">
                <IconButton
                  label={notAName(`Move rule ${i + 1} up`)}
                  icon={ArrowUp}
                  disabled={busy || i === 0}
                  onClick={() => setRules(moveRule(rules, i, -1))}
                />
                <IconButton
                  label={notAName(`Move rule ${i + 1} down`)}
                  icon={ArrowDown}
                  disabled={busy || i + 1 === rules.length}
                  onClick={() => setRules(moveRule(rules, i, 1))}
                />
                <IconButton
                  label={notAName(`Delete rule ${i + 1}`)}
                  icon={Trash2}
                  disabled={busy}
                  onClick={() => setRules(rules.filter((_, j) => j !== i))}
                />
              </Row>
            </Row>
            <Select
              label="When"
              value={rule.field}
              disabled={busy}
              onChange={event => {
                const field = event.target.value as LetterRule['field']
                update(i, {
                  field,
                  pattern: yesOrNo(field) ? 'yes' : yesOrNo(rule.field) ? '' : rule.pattern,
                })
              }}
            >
              <option value="sender">Sender is</option>
              {!peer && <option value="to">To includes</option>}
              {!peer && <option value="domain">Sender’s domain is</option>}
              {!peer && <option value="remote">From another instance</option>}
              {!peer && <option value="has_files">Has files</option>}
              <option value="subject">Subject contains</option>
              <option value="body">Message contains</option>
            </Select>
            {yesOrNo(rule.field) ? (
              <Select
                label="Match"
                value={rule.pattern}
                disabled={busy}
                onChange={event => update(i, { pattern: event.target.value })}
              >
                <option value="yes">Yes</option>
                <option value="no">No</option>
              </Select>
            ) : (
              <TextField
                label="Match text"
                value={rule.pattern}
                disabled={busy}
                wrong={!!rule.pattern && !validPattern(rule.pattern)}
                placeholder={
                  rule.field === 'domain'
                    ? 'example.org'
                    : rule.field === 'sender' || rule.field === 'to'
                      ? peer
                        ? 'P2P address'
                        : 'Username or name@instance'
                      : 'Words to match'
                }
                onChange={event => update(i, { pattern: event.target.value })}
              />
            )}
            {rule.pattern && !validPattern(rule.pattern) && (
              <FieldError
                message={`Use 1 to ${MAX_RULE_PATTERN} characters of plain text on one line.`}
              />
            )}
            <Select
              label="Then"
              value={rule.action}
              disabled={busy}
              onChange={event => update(i, { action: event.target.value as LetterRule['action'] })}
            >
              <option value="archive">Archive (skip Inbox)</option>
              {!peer && <option value="label">Apply label</option>}
              <option value="mark_read">Mark this message read</option>
              <option value="mute">Mute</option>
              <option value="pin">Pin</option>
            </Select>
            {rule.action === 'label' && (
              <TextField
                label="Label name"
                value={rule.label ?? ''}
                disabled={busy}
                maxLength={MAX_RULE_LABEL}
                wrong={!!rule.label && !validPattern(rule.label)}
                onChange={event => update(i, { label: event.target.value })}
              />
            )}
            <CheckRow
              label="Stop after a match"
              disabled={busy}
              checked={rule.stop}
              onChange={stop => update(i, { stop })}
            />
          </Surface>
        ))}
        <Button
          icon={Plus}
          disabled={busy || rules.length >= MAX_LETTER_RULES}
          onClick={() =>
            setRules([
              ...rules,
              { field: 'subject', pattern: '', action: 'archive', stop: true, enabled: true },
            ])
          }
        >
          Add rule
        </Button>
      </Surface>
    </Stack>
  )
}
