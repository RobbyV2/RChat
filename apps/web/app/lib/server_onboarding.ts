import type { MyJoining, OnboardingConfig } from './automation_source'
import type { ChannelEntry, ChannelsState, EndingsState, ListEntry } from './place/channels'

export interface GuideProgress {
  mode: 'all' | 'picked'
  picked: string[]
  todos: string[]
  welcomeDue: boolean
}

export type ChoiceUpdate = { mode: GuideProgress['mode']; show: string[]; hide: string[] }
export type GuideUpdate = ChoiceUpdate | { todo: string } | { seen: true }
export type GuidePage = 'browse' | 'welcome'
export type GuideState = { config: OnboardingConfig; me: MyJoining; progress: GuideProgress }

export const suggestedChannels = (config: OnboardingConfig, answers: MyJoining['answers']) => {
  const picked = new Set((config.default_channels ?? []).map(String))
  for (const q of config.questions ?? []) {
    const choices = answers[q.id ?? ''] ?? []
    for (const choice of q.options ?? []) {
      if (!choices.includes(choice.id ?? '')) continue
      for (const ch of choice.channels ?? []) picked.add(String(ch))
    }
  }
  return picked
}

export const hasWelcome = (c: OnboardingConfig) => {
  const w = c.welcome
  return !!(w?.message || w?.description || w?.recommended?.length || w?.todos?.length)
}

// A personal view of the list only. Keep the destination of a link, an open thread,
// connected voice and unread mentions reachable, and keep management indexes intact.
export function curated(
  state: ChannelsState,
  ends: EndingsState,
  progress: GuideProgress | undefined,
  threadChannel: string | null
): ChannelsState {
  if (progress?.mode !== 'picked') return state
  const picked = new Set(progress.picked)
  const keep = (c: ChannelEntry) =>
    c.active ||
    c.connected ||
    c.key === threadChannel ||
    !!ends.of.get(c.key)?.mentioned ||
    picked.has(c.key)
  const visible = (rows: ListEntry[]) => {
    const list: ListEntry[] = []
    let divider: ListEntry | undefined
    for (const row of rows) {
      if (row.kind === 'separator') divider = row
      else if (keep(row.channel)) {
        if (divider && list.length) list.push(divider)
        divider = undefined
        list.push(row)
      }
    }
    return list
  }
  return {
    ...state,
    uncategorized: state.uncategorized.filter(keep),
    loose: visible(state.loose),
    categories: state.categories.flatMap(category => {
      const channels = category.channels.filter(keep)
      return channels.length ? [{ ...category, channels, rows: visible(category.rows) }] : []
    }),
  }
}

// Device-only state kept in the current identity's database, one record per room.
export type LocalGuide = {
  mode: GuideProgress['mode']
  show: string[]
  hide: string[]
  seen: boolean
  done: string[]
}
export const initialGuide = (config: OnboardingConfig, alreadyHere: boolean): LocalGuide => ({
  mode: !alreadyHere && config.default_channels?.length ? 'picked' : 'all',
  show: [],
  hide: [],
  seen: alreadyHere,
  done: [],
})

export const updateGuide = (prev: LocalGuide, change: GuideUpdate): LocalGuide => {
  if ('seen' in change) return { ...prev, seen: true }
  if ('todo' in change) return { ...prev, done: [...new Set([...prev.done, change.todo])] }
  const show = new Set(prev.show)
  const hide = new Set(prev.hide)
  for (const id of change.show) {
    show.add(id)
    hide.delete(id)
  }
  for (const id of change.hide) {
    hide.add(id)
    show.delete(id)
  }
  return { ...prev, mode: change.mode, show: [...show], hide: [...hide] }
}

export function localProgress(
  c: OnboardingConfig,
  me: MyJoining,
  local: LocalGuide
): GuideProgress {
  const picked = suggestedChannels(c, me.answers)
  for (const id of local.show) picked.add(id)
  for (const id of local.hide) picked.delete(id)
  const choseRole = c.questions?.some(q =>
    q.options?.some(o => o.roles?.length && me.answers[q.id ?? '']?.includes(o.id ?? ''))
  )
  return {
    mode: local.mode,
    picked: [...picked],
    todos: (c.welcome?.todos ?? []).flatMap(t =>
      t.id && (t.kind === 'pick_roles' ? choseRole : local.done.includes(t.id)) ? [t.id] : []
    ),
    welcomeDue: me.state === 'in' && !local.seen && hasWelcome(c),
  }
}
