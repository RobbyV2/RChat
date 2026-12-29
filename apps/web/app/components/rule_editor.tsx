'use client'

import { Covered } from './covered'
import { Button, IconButton, Chip, CardButton, TriButton, TextField, Select } from './controls'
import { useEffect, useRef, useState, type ReactNode } from 'react'
import { Check, Slash, X } from 'lucide-react'
import {
  TRIS,
  TRI_TEXT,
  clearBlock,
  groupItems,
  matchItems,
  modeBlock,
  orderSubjects,
  ruleItems,
  subjectKind,
  triBlock,
  triOf,
  viewAs,
  withRows,
  withTri,
  type PermItem,
  type RuleRow,
  type RuleSource,
  type Tri,
} from '../lib/perm_source'
import { hasBit, type Ow } from '../lib/perms'
import { stableKey } from '../lib/stable_key'
import { Row, RowText, Stack, Surface } from './layout'
import { notAName, labelWith, type Label } from '../lib/names'

// The rules of a channel or category, for hosted servers and P2P rooms alike: the subjects with a
// rule (@everyone, roles, members), each permission of the selected one as Allow, Inherit or
// Deny, member rules that override or combine with their roles, and what a subject holds there.

const TRI_ICON = { allow: Check, inherit: Slash, deny: X } as const

function TriControl({
  item,
  value,
  blockOf,
  onPick,
}: {
  item: PermItem
  value: Tri
  blockOf: (tri: Tri) => string | null
  onPick: (tri: Tri) => void
}) {
  return (
    <div
      role="group"
      aria-label={item.label}
      data-icon-actions=""
      className="ml-auto flex max-w-full shrink-0 overflow-hidden rounded-full edge-outline-variant"
    >
      {TRIS.map(tri => {
        const Icon = TRI_ICON[tri]
        const on = tri === value
        const block = on ? null : blockOf(tri)
        const name = notAName(`${TRI_TEXT[tri]} ${item.label}`)
        return (
          <TriButton
            key={tri}
            icon={Icon}
            tone={tri === 'allow' ? 'allow' : tri === 'deny' ? 'deny' : 'neutral'}
            on={on}
            label={name}
            tooltip={block === null ? name : notAName(block)}
            disabled={!!block}
            onClick={() => !on && onPick(tri)}
          />
        )
      })}
    </div>
  )
}

export interface SubjectChoice {
  subject: string
  label: string
}

export function RuleEditor({
  src,
  label,
  render,
  addable,
  roleOrder,
  memberPicker,
  empty,
  children,
}: {
  src: RuleSource
  // A subject's name as text (labels), and as shown in the list.
  label: (subject: string) => Label
  render: (subject: string) => ReactNode
  // Roles (and @everyone) that may get a rule, highest first.
  addable: SubjectChoice[]
  roleOrder: string[]
  memberPicker?: (pick: (subject: string) => void) => ReactNode
  empty?: string
  children?: ReactNode
}) {
  const [selected, setSelected] = useState<string | null>(null)
  const [pending, setPending] = useState<string[]>([])
  const [adding, setAdding] = useState('')
  const [q, setQ] = useState('')
  const [as, setAs] = useState('')
  // Rules as our own writes leave them (null: taken away) until the place shows them. Writes go
  // one at a time, each from the rule the one before left, so quick changes keep each other.
  const [local, setLocal] = useState<Record<string, RuleRow | null>>({})
  const queue = useRef<Promise<unknown>>(Promise.resolve())
  const inFlight = useRef(0)
  const shownKey = stableKey(src.rows)
  useEffect(() => {
    if (inFlight.current === 0) setLocal({})
  }, [shownKey])
  const enqueue = (run: () => Promise<unknown>) => {
    inFlight.current += 1
    queue.current = queue.current
      .then(run)
      .catch(() => undefined)
      .finally(() => {
        inFlight.current -= 1
        if (inFlight.current === 0) setLocal({})
      })
  }
  const view = withRows(src, [
    ...src.rows.filter(r => !(r.subject in local)),
    ...Object.values(local).filter((r): r is RuleRow => r !== null),
  ])
  const listed = new Set(view.rows.map(r => r.subject))
  const subjects = orderSubjects(
    [...listed, ...pending.filter(s => !listed.has(s))],
    src.everyone,
    roleOrder,
    label
  )
  const current = selected && subjects.includes(selected) ? selected : (subjects[0] ?? null)
  const add = (subject: string) => {
    if (!listed.has(subject)) setPending(p => [...p.filter(x => x !== subject), subject])
    setSelected(subject)
  }
  const remove = (subject: string) => {
    setPending(p => p.filter(x => x !== subject))
    if (!listed.has(subject)) return
    setLocal(l => ({ ...l, [subject]: null }))
    enqueue(() => src.clear(subject))
  }
  const items = ruleItems(src.ruleset, src.place)
  const row = current ? view.rows.find(r => r.subject === current) : undefined
  const put = (subject: string, rule: Ow, merge: boolean) => {
    const none = rule.allow === 0n && rule.deny === 0n
    if (none) setPending(p => [...p.filter(x => x !== subject), subject])
    setLocal(l => ({ ...l, [subject]: none ? null : { subject, ...rule, merge } }))
    enqueue(() => src.write(subject, rule, merge))
  }
  const pick = (bit: bigint, tri: Tri) => {
    if (current) put(current, withTri(row, bit, tri), row?.merge ?? false)
  }
  const picker = memberPicker?.(add)
  const choices = addable.filter(c => !listed.has(c.subject) && !pending.includes(c.subject))
  const shown = groupItems(matchItems(items, q))
  const viewable = orderSubjects(
    [...new Set([src.everyone, ...roleOrder, ...subjects])],
    src.everyone,
    roleOrder,
    label
  )
  const viewed = as && viewable.includes(as) ? as : null
  return (
    <Surface data-rule-editor pad="sm" gap="sm" tone="low" radius="lg">
      {children}
      {subjects.length === 0 && empty && <p className="text-xs text-on-surface-variant">{empty}</p>}
      <Stack as="ul" aria-label="Rules" gap="2xs" look="empty:hidden">
        {subjects.map(s => {
          const name = label(s)
          const block = clearBlock(view, s)
          return (
            <Surface
              key={s}
              as="li"
              data-rule-subject={s}
              title={listed.has(s) && block ? block : undefined}
              pad="none"
              tone={s === current ? 'secondary' : 'plain'}
              radius="lg"
            >
              <Row gap="2xs">
                <CardButton
                  onClick={() => setSelected(s)}
                  place="min-w-0 flex-1"
                  pad="sm"
                  pressed={s === current}
                >
                  {render(s)}
                </CardButton>
                <IconButton
                  icon={X}
                  label={labelWith`Remove ${name}`}
                  tone="danger"
                  size="sm"
                  type="button"
                  onClick={() => remove(s)}
                  disabled={listed.has(s) && !!block}
                  place="shrink-0 disabled:pointer-events-none"
                />
              </Row>
            </Surface>
          )
        })}
      </Stack>
      <Row gap="sm" align="start" wrap look="empty:hidden">
        {choices.length > 0 && (
          <Row gap="sm" wrap lineGap="2xs" place="grow basis-48">
            <Stack gap="none" place="grow basis-28">
              <Select
                value={adding}
                onChange={e => setAdding(e.target.value)}
                title="Add role"
                label="Add role"
                labelShown={false}
              >
                <option value="">Add role…</option>
                {choices.map(c => (
                  <option key={c.subject} value={c.subject}>
                    {c.label}
                  </option>
                ))}
              </Select>
            </Stack>
            <Button
              type="button"
              onClick={() => {
                if (!adding) return
                add(adding)
                setAdding('')
              }}
            >
              Add
            </Button>
          </Row>
        )}
        {picker && (
          <Stack gap="none" place="grow basis-48">
            {picker}
          </Stack>
        )}
      </Row>
      {current && (
        <Surface
          as="section"
          data-rule-for={current}
          aria-label={`Permissions for ${label(current)}`}
          pad="sm"
          inset="ends"
          gap="sm"
          tone="plain"
          radius="none"
          border="top"
        >
          <p className="text-xs font-medium wrap-anywhere text-on-surface-variant">
            Permissions for <Covered what="role">{label(current)}</Covered>
          </p>
          {src.merges && subjectKind(current, src.everyone) === 'member' && (
            <Row role="group" aria-label="Member rule" gap="2xs" wrap>
              {[false, true].map(merge => {
                const on = (row?.merge ?? false) === merge
                const text = merge ? 'Combines with their roles' : 'Overrides their roles'
                const block = row
                  ? on
                    ? null
                    : modeBlock(view, current)
                  : 'Set a permission first'
                return (
                  <Chip
                    key={text}
                    plain
                    disabled={!!block}
                    title={notAName(block ?? text)}
                    onClick={() =>
                      row && !on && put(current, { allow: row.allow, deny: row.deny }, merge)
                    }
                    on={on}
                  >
                    <span className="wrap-anywhere">{text}</span>
                  </Chip>
                )
              })}
            </Row>
          )}
          {items.length > 6 && (
            <TextField
              type="search"
              value={q}
              onChange={e => setQ(e.target.value)}
              placeholder="Search permissions"
              label="Search permissions"
              labelShown={false}
            />
          )}
          {shown.map(g => (
            <Stack key={g.group} gap="2xs">
              <p className="text-xs font-medium tracking-wide text-on-surface-variant uppercase">
                {g.group}
              </p>
              {g.items.map(item => (
                <Row key={item.name} data-perm={item.name} gap="sm" wrap lineGap="3xs" text="sm">
                  <RowText label={item.label} line={item.hint} layout="wrap" />
                  <TriControl
                    item={item}
                    value={triOf(row, item.bit)}
                    blockOf={tri => triBlock(view, current, item.bit, tri)}
                    onPick={tri => pick(item.bit, tri)}
                  />
                </Row>
              ))}
            </Stack>
          ))}
          {shown.length === 0 && (
            <p className="text-xs text-on-surface-variant">No matching permissions.</p>
          )}
        </Surface>
      )}
      <Surface pad="sm" inset="ends" gap="2xs" tone="plain" radius="none" border="top">
        <Row as="label" gap="sm" wrap lineGap="2xs">
          <span className="text-xs text-on-surface-variant">View as</span>
          <Select
            grow
            basis={28}
            value={viewed ?? ''}
            onChange={e => setAs(e.target.value)}
            label="View as"
            labelShown={false}
            size="sm"
          >
            <option value="">Choose…</option>
            {viewable.map(s => (
              <option key={s} value={s}>
                {label(s)}
              </option>
            ))}
          </Select>
        </Row>
        {viewed && <ViewAs src={view} subject={viewed} items={items} />}
      </Surface>
    </Surface>
  )
}

function ViewAs({ src, subject, items }: { src: RuleSource; subject: string; items: PermItem[] }) {
  const mask = viewAs(src, subject)
  return (
    <Row as="ul" aria-label="What they can do" data-view-as gap="2xs" wrap>
      {items.map(item => {
        const can = hasBit(mask, src.canonical(item.bit))
        const Icon = can ? Check : X
        return (
          <Surface
            key={item.name}
            data-can={can ? 'yes' : 'no'}
            as="li"
            row
            pad="sm"
            inset="chip"
            gap="2xs"
            tone="plain"
            radius="full"
            text="xs"
            look={
              can
                ? 'bg-primary-container text-on-primary-container'
                : 'bg-surface-container-highest text-on-surface-variant line-through'
            }
          >
            <Icon size={12} aria-hidden className="shrink-0" />
            <span className="wrap-anywhere">{item.label}</span>
            <span className="sr-only">{can ? 'allowed' : 'not allowed'}</span>
          </Surface>
        )
      })}
    </Row>
  )
}
