// The compliance archive's export on the site administration page: the days it covers and the
// address and file name of the download.

// The most days one export covers.
export const EXPORT_DAYS_MAX = 366

export const COMPLIANCE_TITLE = 'Compliance archive'
export const COMPLIANCE_LINE =
  'Download what the compliance member read in encrypted places, as JSON lines by day.'
export const COMPLIANCE_OFF =
  'No compliance service is running. It runs on a copy with E2EE_COMPLIANCE_KEY_FILE and E2EE_COMPLIANCE_DIR set.'
export const COMPLIANCE_ELSEWHERE =
  'Only the copy that runs the compliance service can export. Send this page there.'

const DAY_MS = 86_400_000
const DAY = /^(\d{4})-(\d{2})-(\d{2})$/

// A `YYYY-MM-DD` day as UTC midnight in milliseconds, or null.
const dayOf = (text: string): number | null => {
  const m = DAY.exec(text)
  if (!m) return null
  const at = Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]))
  return new Date(at).toISOString().slice(0, 10) === text ? at : null
}

// Why the range can't be exported, or null when it can.
export const rangeProblem = (from: string, to: string): string | null => {
  const start = dayOf(from)
  const end = dayOf(to)
  if (start === null || end === null) return 'Pick both days'
  const days = (end - start) / DAY_MS
  if (days < 0) return 'The first day comes after the last'
  if (days >= EXPORT_DAYS_MAX) return 'Pick a range of at most 366 days'
  return null
}

// The export's path under the API base.
export const exportPath = (from: string, to: string) =>
  `/admin/e2ee/compliance/export?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`

export const exportName = (from: string, to: string) => `compliance-${from}-${to}.jsonl`

// Today in UTC as `YYYY-MM-DD`.
export const utcDay = (ms: number) => new Date(ms).toISOString().slice(0, 10)
