import type { Form, Franked, ReportForms, ReportRow } from './api/gen'
import type { BadgeTone } from './controls'
import { defaultForms } from './report_rules'

// Reports in a hosted server or a P2P room, as one list and one dialog draw them: what a report
// is about, its reason and note, where its moderator left it, and the form whose reasons the
// dialog offers.

// The longest note a report takes (the instance's limit too).
export const REPORT_NOTE_MAX = 1000

export type ReportStatus = 'open' | 'in_review' | 'resolved' | 'dismissed'

export const REPORT_STATUSES: readonly ReportStatus[] = [
  'open',
  'in_review',
  'resolved',
  'dismissed',
]

export const STATUS_LABEL: Record<ReportStatus, string> = {
  open: 'Open',
  in_review: 'In review',
  resolved: 'Resolved',
  dismissed: 'Dismissed',
}

// What a report is about. `who`: a hosted username or a P2P identity key.
export type ReportAbout =
  | { kind: 'message'; id: string; channel: string }
  | { kind: 'member'; who: string }
  | { kind: 'server' }

// A report as the panel lists it.
export interface ReportItem {
  id: string
  at: number
  // The reporter (username or identity key), null where it isn't shown.
  from: string | null
  // The automation that filed it, as named when the report was received.
  automation?: string
  about: ReportAbout['kind']
  // Who it is about, when it is about someone: username or identity key.
  target: string | null
  excerpt: string
  reason: string
  note: string
  status: ReportStatus
}

export const formIdOf = (about: ReportAbout['kind']) =>
  about === 'message' ? 'message' : about === 'member' ? 'user' : 'server'

// The form for what a report is about, from `forms` (the instance's on hosted servers, the
// shared defaults in P2P rooms).
export const formFor = (forms: ReportForms, about: ReportAbout['kind']): Form | null =>
  forms.forms.find(f => f.id === formIdOf(about) && f.enabled !== false) ?? null

export interface Reason {
  id: string
  label: string
}

// The reasons the form offers.
export const reasonsOf = (form: Form | null): Reason[] =>
  form?.fields?.find(f => f.id === 'reason')?.options ?? []

// What a P2P room's reports are filled in against.
export const p2pForms = (): ReportForms => defaultForms()

export const reasonLabel = (reasons: Reason[], id: string) =>
  reasons.find(r => r.id === id)?.label ?? 'Other'

// A hosted report row as the panel lists it.
export const hostedItem = (r: ReportRow): ReportItem => ({
  id: String(r.id),
  at: r.created_at * 1000,
  from: r.reporter?.username ?? null,
  automation: r.automation ?? undefined,
  about: r.target_kind === 'message' ? 'message' : r.target_kind === 'server' ? 'server' : 'member',
  target: r.target?.username ?? null,
  excerpt: r.excerpt,
  reason: r.reason_label ?? r.reason,
  note: '',
  status: r.status,
})

export const openCount = (items: readonly Pick<ReportItem, 'status'>[]) =>
  items.filter(i => i.status === 'open' || i.status === 'in_review').length

// What a report row is about, as the instance's list names it.
export const rowAbout = (r: Pick<ReportRow, 'target_kind' | 'form_label'>) =>
  r.target_kind === 'message'
    ? 'Message'
    : r.target_kind === 'member'
      ? 'Member'
      : r.target_kind === 'account'
        ? 'Account'
        : r.target_kind === 'application'
          ? 'Application'
          : r.target_kind === 'server'
            ? 'Server'
            : r.form_label

export interface ProofMark {
  label: string
  tone: BadgeTone
  line: string
}

// What the check of an encrypted message's reveal says: verified when the text is what the
// author's device signed and committed to. Null for a message that wasn't encrypted.
export const proofMark = (f: Franked | null | undefined): ProofMark | null => {
  if (!f) return null
  if (f.verified && !f.author_mismatch)
    return {
      label: 'Verified',
      tone: 'primary',
      line: f.ping_mismatch
        ? "Matches what the author's device sent. The reply shown with it differs."
        : "Matches what the author's device sent.",
    }
  return {
    label: 'Not verified',
    tone: 'error',
    line: f.author_mismatch
      ? 'It names another sender than its author.'
      : "It doesn't match what the author's device sent.",
  }
}
