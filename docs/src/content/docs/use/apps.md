---
title: The apps
description: The web app, the installable app and the desktop and mobile apps on Linux, Windows, macOS, iOS and Android.
sidebar:
  order: 9
---

Every instance serves the web app at its address. The desktop and mobile apps carry the same app without a server of their own: on first launch, they ask for the address of an RChat instance. All of them hold several accounts on several instances.

## In the browser

The web app runs in current Chrome, Edge and Firefox, and in Safari from version 16.4, on iOS too. Browsers that support it can install it as an app from the browser's menu. On iPhone and iPad, an app added to the home screen keeps its data longer than a Safari tab, [P2P identities](/docs/use/p2p/) included.

The client-only web build lets people choose the instances they use when they open it (see [Deploy from source](/docs/run/from-source/)).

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

## On a computer

On Windows, choose the setup program for your account or the MSI for a managed installation. On macOS, open the disk image and drag the app to Applications. On Linux, install the package for your distribution or put the AppImage in a permanent folder and make it executable.

The Linux packages install a launcher and icons for Wayland and X11. For an AppImage, open **Settings → Desktop app** and turn on **Show in the application menu**. This also offers the app for `.rchat` files and `rchat://` links. Turn it off before moving the file. Your system keeps its preferred handlers.

Open a `.rchat` export to preview it in **Settings → Sync config**. Choose what to apply. For files over 256 MB, use **Import file** there.

### Startup and privacy

**Start on login** lets you open the app, start a server you’ve set up, or do both. When only the server starts, open the app from your launcher to see the window. **Start hidden** needs a tray. Without one, the window opens and closing it quits the app.

In **Settings → Desktop app → Streamer mode**, choose which programs turn on streamer mode. Type an executable name or choose a running program. The list stays on this computer. Anyone watching your screen can see it while it’s open.

### Updates

Use **Check for updates** to check GitHub once. Checking at startup is optional. You can choose weekly builds, download an update and keep working until you’re ready to restart. The app verifies the signed download before offering to install it. Restarting ends calls and briefly disconnects people using a server on this computer.

Use your package manager for Linux packages and Scoop installs. An unsigned development build may have no update channel.

### Removing the app

Back up any keys and server data you need before removing app data. Turn off **Start on login** and, for an AppImage, **Show in the application menu**. Quit the app from its menu. Closing the window may leave it running.

- On Windows, use **Settings → Apps → Installed apps**. For Scoop, run `scoop uninstall rchat`.
- On macOS, move the app to the Trash. If you used Homebrew, run `brew uninstall --cask rchat`.
- On Linux, remove the package with the same package manager or delete the AppImage.

## Building them

The apps are built with Tauri, which has its own prerequisites per platform.

| Command                                                             | Result                                                                     |
| ------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| `just src desktop-build`                                            | Installers for this platform in `target/release/bundle/`.                  |
| `just src mobile-init android`, then `just src android-build`       | A debug APK in `apps/desktop/src-tauri/gen/android/app/build/outputs/apk`. |
| `just src mobile-init ios`, then `just src ios-sideload` (on a Mac) | `apps/desktop/src-tauri/gen/apple/build/RChat_sideload.ipa`.               |
| `just src desktop`                                                  | The desktop app against the web dev server, with hot reload.               |
