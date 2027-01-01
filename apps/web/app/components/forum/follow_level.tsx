import { Select } from '../controls'

export function FollowLevel({
  thread = false,
  level,
  busy,
  update,
}: {
  thread?: boolean
  level?: string | null
  busy: boolean
  update(value: string): void
}) {
  const label = thread ? 'Follow thread' : 'Follow post'
  return (
    <Select
      label={label}
      labelShown={false}
      size={thread ? 'sm' : 'md'}
      surface={thread ? 'high' : undefined}
      grow
      value={level === undefined ? 'unknown' : (level ?? '')}
      disabled={busy}
      onChange={e => update(e.currentTarget.value)}
    >
      {level === undefined && (
        <option value="unknown" disabled hidden>
          {label}
        </option>
      )}
      <option value="">Not following</option>
      <option value="all">All replies</option>
      <option value="mentions">Mentions only</option>
    </Select>
  )
}
