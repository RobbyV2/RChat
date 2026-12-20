'use client'
import { ask, ops } from '../../../lib/asks'
import { Button } from '../../controls'
import { Row, Stack, Surface } from '../../layout'
import { Loaded, useAccountSource } from '../../loaded'

export function Deliveries({ id }: { id: string }) {
  const [load, source] = useAccountSource(
    () => ask.call(ops.logout_deliveries, { path: { id } }),
    [id]
  )
  return (
    <Stack gap="md">
      <Row gap="sm" justify="between" wrap>
        <h3 className="font-medium">Sign-out notices · last seven days</h3>
        <Button onClick={() => source.refresh()}>Refresh</Button>
      </Row>
      <Loaded load={load} what="sign-out notices" empty="No recent sign-out notices.">
        {rows => (
          <Stack gap="sm">
            {rows.some(row => row.status === 'failed') && (
              <p role="status">
                Sign-out notices are failing. Check the back-channel address under Sign-in.
              </p>
            )}
            {rows.map(row => (
              <Surface key={row.id} tone="low" pad="sm" radius="md" gap="xs">
                <Row gap="sm" wrap justify="between">
                  <strong>{row.status}</strong>
                  <span className="text-sm">
                    {new Date(row.created_at * 1000).toLocaleString()}
                  </span>
                </Row>
                <p className="text-sm">
                  {row.attempts} {row.attempts === 1 ? 'attempt' : 'attempts'}
                  {row.last_code && ' · HTTP ' + row.last_code}
                  {row.last_error && ' · ' + row.last_error}
                </p>
              </Surface>
            ))}
          </Stack>
        )}
      </Loaded>
    </Stack>
  )
}
