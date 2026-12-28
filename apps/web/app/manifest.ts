import type { MetadataRoute } from 'next'
import { DEFAULT_THEME_COLOR } from './lib/theme/defaults'

export const dynamic = 'force-static'

export default function manifest(): MetadataRoute.Manifest {
  return {
    name: 'RChat',
    short_name: 'RChat',
    description: 'Anonymous Material chat',
    start_url: '/',
    share_target: {
      action: '/share-target/',
      method: 'POST',
      enctype: 'multipart/form-data',
      params: {
        title: 'title',
        text: 'text',
        url: 'url',
        files: [{ name: 'files', accept: ['*/*'] }],
      },
    },
    display: 'standalone',
    theme_color: DEFAULT_THEME_COLOR,
    background_color: DEFAULT_THEME_COLOR,
    icons: [
      { src: '/icons/icon_192.png', sizes: '192x192', type: 'image/png', purpose: 'any' },
      { src: '/icons/icon_512.png', sizes: '512x512', type: 'image/png', purpose: 'any' },
      {
        src: '/icons/icon_maskable_512.png',
        sizes: '512x512',
        type: 'image/png',
        purpose: 'maskable',
      },
    ],
  }
}
