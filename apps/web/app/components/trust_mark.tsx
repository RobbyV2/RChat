'use client'
import { Shield, ShieldAlert, ShieldCheck } from 'lucide-react'
import { markText, type TrustMark } from '../lib/trust_marks'

const LOOK = {
  verified: { Icon: ShieldCheck, cls: 'text-status-green' },
  warning: { Icon: ShieldAlert, cls: 'text-error' },
  unverified: { Icon: Shield, cls: 'text-on-surface-variant' },
  changed: { Icon: ShieldAlert, cls: 'text-error' },
} as const

export function TrustShield({
  kind,
  size = 16,
  id,
}: {
  kind: TrustMark
  size?: number
  id?: string
}) {
  const { Icon, cls } = LOOK[kind]
  const text = markText(kind)
  return (
    <span
      id={id}
      title={text}
      aria-label={text}
      role="img"
      data-shield={kind}
      className={`shrink-0 ${cls}`}
    >
      <Icon size={size} />
    </span>
  )
}
