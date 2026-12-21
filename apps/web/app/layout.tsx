import { TooltipHost } from './components/tooltip'
import { ShareTarget } from './components/share_target'
import type { Metadata, Viewport } from 'next'
import './globals.css'
import PwaRegister from './components/pwa_register'
import ViewportHeight from './components/viewport_height'
import TitleBar from './components/title_bar'
import DesktopBridge from './components/desktop_bridge'
import InstanceLinkPresenter from './components/instance_link_dialog'
import MobileBridge from './components/mobile_bridge'
import { NetworkChanges } from './components/network_changes'
import { DisplayHost } from './components/display_host'
import { ActionToasts } from './components/action_toasts'
import { EARLY_ZOOM } from './lib/display'
import { EARLY_STYLE } from './lib/fx/style'

export const metadata: Metadata = {
  title: 'RChat',
  description: 'Anonymous Material chat',
  icons: {
    icon: [
      { url: '/favicon.ico', sizes: 'any' },
      { url: '/rchat_r.png', type: 'image/png' },
    ],
    apple: '/icons/apple_touch_icon.png',
  },
  appleWebApp: { capable: true, title: 'RChat', statusBarStyle: 'black-translucent' },
}

export const viewport: Viewport = {
  themeColor: '#141218',
  width: 'device-width',
  initialScale: 1,
  viewportFit: 'cover',
}

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en" suppressHydrationWarning>
      <body className="antialiased">
        <script
          dangerouslySetInnerHTML={{
            __html:
              "try{var d=window.__RCHAT_DESKTOP__;if(d&&d.os)document.documentElement.dataset.chrome=d.os}catch(e){}try{var t=localStorage.getItem('rchat_theme')||'dark';document.documentElement.dataset.theme=t;var m=document.querySelector('meta[name=\"theme-color\"]');if(m)m.setAttribute('content',t==='light'?'#fef7ff':t==='black'?'#000000':'#141218');var c=localStorage.getItem('rchat_theme_active_css'),i=localStorage.getItem('rchat_theme_active_id'),a=localStorage.getItem('rchat_theme_active');if(c&&i&&a===i){var s=document.createElement('style');s.id='rchat-custom-theme';s.textContent=c;document.head.appendChild(s);document.documentElement.dataset.rchatCustomTheme=i}}catch(e){}" +
              EARLY_ZOOM +
              EARLY_STYLE,
          }}
        />
        <TitleBar />
        <PwaRegister />
        <ShareTarget />
        <ViewportHeight />
        <DesktopBridge />
        <InstanceLinkPresenter />
        <MobileBridge />
        <DisplayHost />
        <NetworkChanges />
        <ActionToasts />
        <TooltipHost />
        {children}
      </body>
    </html>
  )
}
