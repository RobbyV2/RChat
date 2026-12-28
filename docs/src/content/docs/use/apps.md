---
title: The apps
description: The web app, the installable app and the desktop and mobile apps on Linux, Windows, macOS, iOS and Android.
sidebar:
  order: 9
---

Every instance serves the web app at the instance's address. The desktop and mobile apps bundle the web client without a server: on first launch, they ask for an RChat instance address. All clients hold multiple accounts across multiple instances.

## In the browser

The web app runs in current Chrome, Edge and Firefox, and in Safari from version 16.4, on iOS too. Supported browsers can install the web app from the browser menu. On iPhone and iPad, an app added to the home screen retains data longer than a Safari tab, including [P2P identities](/docs/use/p2p/).

The client-only web build lets users choose instances on first open (see [Deploy from source](/docs/run/from-source/)).

## Desktop and mobile

| Platform | Release files                                                   | Minimum     |
| -------- | --------------------------------------------------------------- | ----------- |
| Windows  | `.msi` and `-setup.exe` installers                              |             |
| macOS    | `RChat_<version>_universal.dmg`                                 | macOS 11    |
| Linux    | `.deb` and `.AppImage`, plus `.rpm` in stable releases          | glibc 2.35  |
| Android  | `RChat_<version>_android.apk`                                   | Android 7.0 |
| iOS      | `RChat_<version>_ios_sideload.ipa`, an unsigned developer build | iOS 16.4    |

Stable releases and weekly pre-releases (`weekly-YYYY-MM-DD`, every Monday) are on GitHub Releases. `packaging/` holds manifests for AUR, Homebrew, Scoop and winget.

The Android and iOS apps keep their data out of device backups and transfers, so encryption keys stay on the phone that made them.

## On a phone

Swipe left from the right edge to go back one step. A swipe inward from the left edge works too. The first swipe closes an open panel before leaving the page. A swipe in the middle of a chat still opens its drawers.

Pull down on the handle to close a bottom sheet. You can also pull down from a blank part of a sheet when its content is scrolled to the top. Tap a profile picture or banner to open the full image, then choose **Save** to download it. On a computer, click the image or focus it and press Enter.

## Android updates

Install the APK from [GitHub Releases](https://github.com/RobbyV2/RChat/releases). Stable and weekly APKs share a signing certificate. If you switch from a weekly build to stable, wait for a stable build with a higher Android build number.

If your installed APK used a temporary signing key, Android will reject the update because the certificates differ. A fresh install is required. **Before uninstalling**, confirm you can sign back into each account and export any [P2P identities](/docs/use/p2p/#your-p2p-identity) you need through **Settings → Sync config**. Uninstalling deletes local data.

## On a computer

On Windows, choose the setup program for your account or the MSI for a managed installation. On macOS, open the disk image and drag the app to Applications. On Linux, install the package for your distribution or put the AppImage in a permanent folder and make the file executable.

The Linux packages install a launcher and icons for Wayland and X11. For an AppImage, open **Settings → Desktop app** and turn on **Show in the application menu** (this also registers `.rchat` files and `rchat://` links). Turn **Show in the application menu** off before moving the AppImage. Your system keeps existing preferred handlers.

Open a `.rchat` export to preview the contents in **Settings → Sync config**, then choose what to apply. For files over 256 MB, use **Import file** in **Sync config**.

### Startup and privacy

**Start on login** lets you open the app, start a local server, or both. When only the server starts, open the app from your launcher to see the window. **Start hidden** needs a system tray; without a tray, the window opens and closing the window quits the app.

In **Settings → Desktop app → Streamer mode**, choose which programs turn on streamer mode by typing an executable name or picking a running program. The list stays on this computer; anyone watching your screen can see the list while **Streamer mode** settings are open.

### Updates

Use **Check for updates** to check GitHub once. Checking at startup is optional. You can choose weekly builds, download an update and keep working until you’re ready to restart. The app verifies the signed download before offering to install. Restarting ends calls and briefly disconnects people using a server on this computer.

Use your package manager for Linux packages and Scoop installs. An unsigned development build may have no update channel.

### Removing the app

Back up any keys and server data you need before removing app data. Turn off **Start on login** and, for an AppImage, **Show in the application menu**. Quit the app from the app menu (closing the window may leave the app running).

- On Windows, use **Settings → Apps → Installed apps**. For Scoop, run `scoop uninstall rchat`.
- On macOS, move the app to the Trash. If you used Homebrew, run `brew uninstall --cask rchat`.
- On Linux, remove the package with your package manager or delete the AppImage.

## Building the apps

The apps are built with Tauri, which has platform-specific prerequisites.

| Command                                                             | Result                                                                     |
| ------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| `just src desktop-build`                                            | Installers for this platform in `target/release/bundle/`.                  |
| `just src mobile-init android`, then `just src android-build`       | A debug APK in `apps/desktop/src-tauri/gen/android/app/build/outputs/apk`. |
| `just src mobile-init ios`, then `just src ios-sideload` (on a Mac) | `apps/desktop/src-tauri/gen/apple/build/RChat_sideload.ipa`.               |
| `just src desktop`                                                  | The desktop app against the web dev server, with hot reload.               |
