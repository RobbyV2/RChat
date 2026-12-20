import { expect, test } from 'bun:test'
import { serviceHost } from '../identity/metadata'

test('a metadata client is identified by the service host, not by a name or a path', () => {
  expect(serviceHost('https://EXAMPLE.org:444/publisher/app.json')).toBe('example.org:444')
  expect(serviceHost('https://bücher.example/app.json')).toBe('xn--bcher-kva.example')
  for (const invalid of [
    'app_abcdefgh',
    'https://',
    'http://chat.example/app',
    'https://chat.example/',
    'https://chat.example/id#fragment',
    'https://other@chat.example/id',
  ]) {
    expect(serviceHost(invalid)).toBeNull()
  }
})
