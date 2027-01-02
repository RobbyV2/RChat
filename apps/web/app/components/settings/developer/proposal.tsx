import type { ApplicationPerson, ApplicationProposal } from '../../../lib/api/gen'
import { personCalled } from '../../../lib/names'
import { Button } from '../../controls'
import { Row, Stack, Surface } from '../../layout'
import { Name } from '../../name'
import { Masked } from '../../ui'

const date = (at: number) => new Date(at * 1000).toLocaleString()
// Values are server-supplied descriptions for the vote. Do not put an icon's
// base64 image into the text or render arbitrary keys as interactive markup.
function ProposalDetail({ detail, members }: { detail: unknown; members: ApplicationPerson[] }) {
  if (!detail || typeof detail !== 'object') return null
  const row = detail as Record<string, unknown>
  const fields =
    row.edit && typeof row.edit === 'object' ? Object.entries(row.edit) : Object.entries(row)
  const overlap = Array.isArray(row.overlap) ? row.overlap : []
  return (
    <Stack gap="xs">
      {fields
        .filter(([k]) => !['change', 'action', 'png', 'overlap'].includes(k))
        .map(([k, v]) => (
          <p key={k} className="text-sm">
            {k.replaceAll('_', ' ')} · <Masked text={String(v ?? 'Removed')} />
          </p>
        ))}
      {row.action === 'icon' && typeof row.png === 'string' && (
        <img
          width="64"
          height="64"
          alt="Proposed application icon"
          src={'data:image/png;base64,' + row.png}
        />
      )}
      {overlap.length > 0 && (
        <Row gap="xs" wrap>
          {members
            .filter(m => overlap.includes(m.uid))
            .map(m => (
              <Name key={m.uid} of={personCalled(m.display_name)} />
            ))}
          <span>These owners also manage the server and cannot vote for it.</span>
        </Row>
      )}
    </Stack>
  )
}

export function ProposalCard({
  proposal: p,
  members = [],
  vote,
}: {
  proposal: ApplicationProposal
  members?: ApplicationPerson[]
  vote?: (yes: boolean) => void
}) {
  return (
    <Surface tone="low" radius="lg" pad="md" gap="sm" look="wrap-anywhere">
      <strong>
        {p.change.replaceAll('_', ' ')} · {p.status}
      </strong>
      <ProposalDetail detail={p.detail} members={members} />
      <p className="text-sm">
        {p.yes.length} yes · {p.no.length} no · Needs {p.need} of {p.voters.length}
      </p>
      {p.status === 'open' ? (
        <p className="text-sm">
          {p.time_locked ? 'Applies if nobody objects by ' : 'Closes '}
          {date(p.closes_at)}
        </p>
      ) : (
        p.closed_at && <p className="text-sm">{date(p.closed_at)}</p>
      )}
      {vote && p.status === 'open' && (
        <Row gap="sm" wrap>
          <Button variant="tonal" onClick={() => vote(true)}>
            Vote yes
          </Button>
          <Button variant="tonal" onClick={() => vote(false)}>
            Vote no
          </Button>
        </Row>
      )}
    </Surface>
  )
}
