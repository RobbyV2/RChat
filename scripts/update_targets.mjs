// An installer has one canonical name and a closed set of targets. Older clients may
// request an OS default. Never silently substitute a different Windows installer or a
// package-managed Linux binary for a missing artifact.
/** @param {string} v @returns {Record<string, string[]>} */
export const updateTargets = v => ({
  [`RChat_${v}_universal.app.tar.gz`]: [
    'darwin-aarch64',
    'darwin-aarch64-app',
    'darwin-x86_64',
    'darwin-x86_64-app',
  ],
  [`RChat_${v}_x64-setup.exe`]: ['windows-x86_64', 'windows-x86_64-nsis'],
  [`RChat_${v}_x64_en-US.msi`]: ['windows-x86_64-msi'],
  [`rchat_${v}_amd64.AppImage`]: ['linux-x86_64', 'linux-x86_64-appimage'],
  [`rchat_${v}_amd64.deb`]: ['linux-x86_64-deb'],
  ...(!v.includes('-') ? { [`rchat-${v}-1.x86_64.rpm`]: ['linux-x86_64-rpm'] } : {}),
})
