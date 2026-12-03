// A day of a 5,000-leaf encrypted group at the default limits, costed with the sizes the native
// bench measured, and checked against the expected budget with a 2x margin. Run after
// `cargo bench -p rchat-e2ee --bench mls -- run --sizes 5000 --json <file>`:
// bun scripts/load/e2ee/budget.ts <file>
// `--dry` checks an empty plan, which fails on the missing sizes.
import { readFileSync } from 'node:fs'

const LEAVES = 5_000
const DAY = 86_400
const MB = 1_000_000

// The defaults the day runs at.
const REMOVE_BATCH_SECS = 3_600
const LARGE_COMMIT_BATCH_SECS = 30
const GUEST_JOINS_PER_MINUTE = 30

// The day.
const SIGN_OUTS = 100
const JOINS = 100
const JOIN_BATCH = 10
const KICKS = 10
const RE_SIGN_INS = 1_000
const SELF_UPDATES = 10
const RESYNCS = 20
const LATE_SECOND_DEVICES = 50

// What one epoch keeps on a device (its content secret, start and end) and one leaf change.
const EPOCH_BYTES = 50
const LEAF_CHANGE_BYTES = 80

// The expected column, per member device, in bytes.
const EXPECTED = {
  housekeeping: 10 * MB,
  security: 4.2 * MB,
  selfUpdates: 4.2 * MB,
  resyncs: 1.5 * MB,
  joins: 53_000,
  guests: 23 * MB,
}
const EXPECTED_GUEST_WELCOMES = 59_000 * MB
const EXPECTED_EPOCHS_QUIET = 160
const EXPECTED_STORAGE_QUIET = 24_000
const MARGIN = 2

type Sizes = Record<string, unknown>

const need = (r: Sizes, path: string): number => {
  const v = path.split('/').reduce<unknown>((at, k) => (at as Sizes | undefined)?.[k], r)
  if (typeof v !== 'number') throw new Error(`missing data: ${path}`)
  return v
}
const flag = (r: Sizes, path: string): boolean => {
  const v = path.split('/').reduce<unknown>((at, k) => (at as Sizes | undefined)?.[k], r)
  if (typeof v !== 'boolean') throw new Error(`missing data: ${path}`)
  return v
}

export const day = (r: Sizes) => {
  const path = Math.max(
    need(r, 'self_update/commit_bytes'),
    need(r, 'remove_one/commit_bytes'),
    need(r, 'remove_ten/commit_bytes')
  )
  const removeProposal = need(r, 'remove_one/proposal_bytes')
  const addProposal = need(r, 'add_ten/proposal_bytes')
  const addShare = need(r, 'add_ten/commit_bytes') / 10
  // A resync joins a group that has had path commits: the day has at least 24.
  const external = need(r, 'external_filled/commit_bytes')
  const welcomeAndTree = need(r, 'welcome_one_bytes') + need(r, 'tree_bytes')

  const housekeepingCommits = Math.ceil(DAY / REMOVE_BATCH_SECS)
  const guests = GUEST_JOINS_PER_MINUTE * (DAY / 60)
  const guestBatches = DAY / LARGE_COMMIT_BATCH_SECS
  const joinBatches = Math.ceil(JOINS / JOIN_BATCH)
  const perDevice = {
    housekeeping: housekeepingCommits * path + SIGN_OUTS * removeProposal,
    security: KICKS * (path + removeProposal),
    selfUpdates: SELF_UPDATES * path,
    resyncs: RESYNCS * external,
    joins: (JOINS + LATE_SECOND_DEVICES) * (addProposal + addShare),
    guests: guests * (addProposal + addShare + removeProposal),
    reSignIns: RE_SIGN_INS * 0,
  }
  const total = Object.values(perDevice).reduce((a, b) => a + b, 0)
  const pathCommits = housekeepingCommits + KICKS + SELF_UPDATES
  const epochsQuiet = housekeepingCommits + KICKS + SELF_UPDATES + RESYNCS + joinBatches
  const epochsGuests = epochsQuiet + guestBatches
  const leafChanges = SIGN_OUTS + JOINS + KICKS + LATE_SECOND_DEVICES
  return {
    perDevice,
    total,
    egress: total * LEAVES,
    guestWelcomes: guests * welcomeAndTree,
    lateWelcomes: LATE_SECOND_DEVICES * welcomeAndTree,
    pathCommits,
    epochsQuiet,
    epochsGuests,
    storageQuiet: epochsQuiet * EPOCH_BYTES + leafChanges * LEAF_CHANGE_BYTES,
    addOnlyWithoutRemove:
      flag(r, 'add_one/add_only_without_remove') && flag(r, 'add_ten/add_only_without_remove'),
    lateWelcomeJoins: flag(r, 'late_welcome/joins'),
  }
}

export const checks = (d: ReturnType<typeof day>): [string, boolean, string][] => {
  const expectedTotal = Object.values(EXPECTED).reduce((a, b) => a + b, 0)
  const row = (name: keyof typeof EXPECTED): [string, boolean, string] => [
    `per device: ${name}`,
    d.perDevice[name] <= MARGIN * EXPECTED[name],
    `${(d.perDevice[name] / MB).toFixed(2)} MB, expected ${(EXPECTED[name] / MB).toFixed(2)} MB`,
  ]
  return [
    row('housekeeping'),
    row('security'),
    row('selfUpdates'),
    row('resyncs'),
    row('joins'),
    row('guests'),
    ['re-sign-ins cost nothing', d.perDevice.reSignIns === 0, '0 bytes'],
    [
      'per device: day',
      d.total <= MARGIN * expectedTotal,
      `${(d.total / MB).toFixed(1)} MB, expected ${(expectedTotal / MB).toFixed(1)} MB`,
    ],
    [
      'DS egress',
      d.egress <= MARGIN * expectedTotal * LEAVES,
      `${(d.egress / 1e9).toFixed(1)} GB, expected ${((expectedTotal * LEAVES) / 1e9).toFixed(1)} GB`,
    ],
    [
      "guests' own Welcome and tree",
      d.guestWelcomes <= MARGIN * EXPECTED_GUEST_WELCOMES,
      `${(d.guestWelcomes / 1e9).toFixed(1)} GB, expected ${(EXPECTED_GUEST_WELCOMES / 1e9).toFixed(0)} GB`,
    ],
    ['path commits', d.pathCommits <= 24 + 10 + 10, `${d.pathCommits}, at most 44`],
    [
      'epochs, quiet day',
      d.epochsQuiet <= MARGIN * EXPECTED_EPOCHS_QUIET,
      `${d.epochsQuiet}, expected about ${EXPECTED_EPOCHS_QUIET}`,
    ],
    [
      'epochs, guests at the full pace',
      d.epochsGuests <= MARGIN * (EXPECTED_EPOCHS_QUIET + 2_880),
      `${d.epochsGuests}, expected at most ${EXPECTED_EPOCHS_QUIET + 2_880}`,
    ],
    [
      'local storage, quiet day',
      d.storageQuiet <= MARGIN * EXPECTED_STORAGE_QUIET,
      `${(d.storageQuiet / 1000).toFixed(1)} KB, expected ${(EXPECTED_STORAGE_QUIET / 1000).toFixed(0)} KB`,
    ],
    ['no Add-only commit carries a Remove', d.addOnlyWithoutRemove, ''],
    ['a late Welcome joins without a resync', d.lateWelcomeJoins, ''],
  ]
}

if (import.meta.main) {
  const [arg] = process.argv.slice(2)
  if (!arg) {
    console.error('Usage: bun scripts/load/e2ee/budget.ts <bench json> | --dry')
    process.exit(2)
  }
  let results: Sizes
  if (arg === '--dry') results = {}
  else {
    const all = JSON.parse(readFileSync(arg, 'utf8')) as { results?: Record<string, Sizes> }
    results = all.results?.[String(LEAVES)] ?? {}
  }
  let failed = 0
  try {
    for (const [name, ok, detail] of checks(day(results))) {
      if (!ok) failed++
      console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail ? `: ${detail}` : ''}`)
    }
  } catch (e) {
    console.error(String(e))
    process.exit(1)
  }
  process.exit(failed ? 1 : 0)
}
