'use client'

import { useId } from 'react'
import { Globe, Lock, Users } from 'lucide-react'
import type { Said } from '../../lib/label'
import { AUDIENCES, type Audience } from '../../lib/profile_posts/model'
import { TextArea } from '../controls'
import { Covered } from '../covered'
import { FirstLine, Row, Stack } from '../layout'
import { Masked } from '../ui'

export function PostText({ text, own }: { text: string; own?: boolean }) {
  return (
    <Covered
      as="p"
      what="status"
      dir="auto"
      look="text-base leading-relaxed whitespace-pre-wrap wrap-anywhere"
    >
      <Masked text={text} own={own} />
    </Covered>
  )
}

// Posts, replies and ActivityPub reports all count trimmed Unicode code points.
export function PostTextField<const L extends string>({
  label,
  value,
  onChange,
  disabled,
  wrong,
  hint,
  autoFocus,
  placeholder,
  rows = 3,
}: {
  label: Said<L>
  value: string
  onChange: (value: string) => void
  disabled: boolean
  wrong: boolean
  hint?: string
  autoFocus?: boolean
  placeholder?: string
  rows?: number
}) {
  const description = useId()
  return (
    <Stack gap="2xs">
      <TextArea
        label={label}
        autoFocus={autoFocus}
        rows={rows}
        resize="y"
        textSize="base"
        dir="auto"
        placeholder={placeholder}
        value={value}
        disabled={disabled}
        aria-describedby={description}
        wrong={wrong}
        onChange={event => onChange(event.target.value)}
      />
      <Row as="p" id={description} gap="xs" wrap text="xs" ink="muted" look="wrap-anywhere">
        {hint && <span>{hint}</span>}
        <span className={`ml-auto text-right tabular-nums${wrong ? ' text-error' : ''}`}>
          {Array.from(value.trim()).length} / 500 characters
        </span>
      </Row>
    </Stack>
  )
}

export const audienceIcon = (audience: Audience) =>
  audience === 'public' ? Globe : audience === 'profile' || audience === 'contacts' ? Users : Lock

export const audienceLabel = (audience: Audience, rss = false) =>
  audience === 'public' && !rss ? 'Public' : AUDIENCES[audience]

export function PostAudience({
  audience,
  id,
  children,
}: {
  audience: Audience
  id?: string
  children?: string
}) {
  const Icon = audienceIcon(audience)
  return (
    <Row as="span" id={id} gap="xs" align="start" text={children ? 'sm' : 'xs'} ink="muted">
      <FirstLine>
        <Icon size={children ? 16 : 14} aria-hidden />
      </FirstLine>
      <span className="wrap-anywhere">{children ?? audienceLabel(audience)}</span>
    </Row>
  )
}
