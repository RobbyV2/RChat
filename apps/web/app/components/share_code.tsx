import { copyText } from '../lib/clipboard'
import type { Said } from '../lib/label'
import { CopyControl } from './share_controls'

export { QrCode } from './share_controls'

export function CopyButton<const L extends string>(props: { text: string; label: Said<L> }) {
  return <CopyControl {...props} copy={copyText} />
}
