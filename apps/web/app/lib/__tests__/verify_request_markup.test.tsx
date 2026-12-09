import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { VerifyRequest } from '../../components/verify_request'

test('a verify request names who asks and offers to compare emoji or wait', () => {
  const html = renderToStaticMarkup(
    <VerifyRequest
      data={{ 'data-p2p-sas-request': '' }}
      actor={null}
      name={<b>Ann</b>}
      onCompare={() => {}}
      onNotNow={() => {}}
    />
  )
  expect(html).toContain('data-p2p-sas-request')
  expect(html).toContain('<b>Ann</b> wants to verify with you')
  expect(html).toContain('Compare emoji')
  expect(html).toContain('Not now')
})
