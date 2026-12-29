import { ROW_INSET } from '../../lib/layout'
import { Grid, Inset, Row } from '../layout'

// Each term stays with its value when the pane only fits one column.
export function AdminFacts({ facts }: { facts: [string, string][] }) {
  return (
    <Inset {...ROW_INSET}>
      <Grid as="dl" cols="cards" gap="xl" lineGap="xs" text="sm">
        {facts.map(([label, value]) => (
          <Row key={label} gap="sm" align="baseline" justify="between" wrap lineGap="3xs">
            <dt className="text-on-surface-variant">{label}</dt>
            <dd className="min-w-0 wrap-anywhere">{value}</dd>
          </Row>
        ))}
      </Grid>
    </Inset>
  )
}
