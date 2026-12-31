<div align="center">

<img src="assets/icon/128x128@2x.png" width="112" alt="">

# StudioLite

**English** · [Русский](README.ru.md)

**Everything an Android project needs besides the code editor, in one lightweight window**

[![Version](https://img.shields.io/github/v/release/UMARJO9/StudioLite?label=version&color=3574f0)](https://github.com/UMARJO9/StudioLite/releases/latest)
![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux-2b2d30)
![Rust](https://img.shields.io/badge/Rust-no%20WebView-e08855)
[![License](https://img.shields.io/badge/license-MIT-6aab73)](LICENSE)

[**Download**](https://github.com/UMARJO9/StudioLite/releases/latest) · [Features](#features) · [Installation](#installation) · [Changelog (in Russian)](CHANGELOG.md)

<img src="docs/images/main.png" alt="Project tree, source code and line authors">

</div>

Do you write code in your favorite editor but keep Android Studio open just for the Run button, Logcat and the emulator?
StudioLite takes over that part: it builds and runs your app, shows its logs, network traffic and screen,
and draws the git graph. It is a single file with no WebView and no background services.

> [!NOTE]
> The interface is in English and Russian. It follows the language of your system; you can change it in the settings.
> The screenshots below show the Russian version.

## Features

### Build and run

Pick a device, module and variant (flavor), and **Run** builds, installs and opens the app. If the emulator is off,
it starts by itself. You see the percentage done, the current step and how long the previous build took.
APKs and AABs have their own build button and are saved to `dist/`.

<img src="docs/images/build.png" alt="Build progress">

### Tests and Gradle tasks

The Tests button runs the unit tests of a module or of the whole project. You see how many are done and which have
passed, failed or been skipped; a failed one shows its cause and leads to the line of code. Run the failed ones, one
class or one test again. Type any other Gradle task yourself: favorites and recent ones stay at hand.

### Network inspector

See your app's requests with headers and bodies: HTTPS, HTTP/2, gRPC and WebSocket. Mock a server response,
edit and resend a request, slow the network down to 3G or turn it off. Recordings can be saved as HAR.

<img src="docs/images/network.png" alt="Request list and response body">

### Logcat

It starts with your app only, without the system noise. If the app crashes, the cause is shown at the top, and a button
next to it opens the right line of code. Search understands `word`, `-exclude` and `tag:Name`.

<img src="docs/images/logcat.png" alt="App crash in the log">

### Git

A graph of all branches, line-by-line changes for every commit, stashes, and line authors right in the file. Modified
and new files are highlighted in the project tree, and a button above it leaves only what is not committed yet.

<img src="docs/images/git.png" alt="Commit graph">

### Project chat

Connects to a command-line agent installed on your computer. It reads the project and suggests edits, and you decide
what it may do: read only, ask before every action, or act more freely. File changes are shown line by line.

<img src="docs/images/chat.png" alt="Chat with a file edit">

### And more

| | |
| --- | --- |
| **Phone screen in a window** | Live video with mouse and keyboard control. Nothing is installed on the phone |
| **Phone over Wi‑Fi** | Connect with a QR code, a pairing code or an address |
| **Screen profiling** | Screenshot, requests, dropped frames and recomposition count for every Compose screen |
| **Performance** | Processor, memory and frames of your app over the last five minutes. Nothing is installed on the phone |
| **Project search** | Press Shift twice to search file names and text at once; `mact` finds `MainActivity` |
| **Customizable toolbar** | Buttons can be rearranged or hidden |
| **Downloads** | Lists of Android SDK packages and Java versions right in the settings: download, update, choose. Change the version of Gradle and the Android plugin in the project files |
| **Two languages** | English and Russian: same as the system, or your choice in the settings |

## Installation

Download the file for your system from the [releases page](https://github.com/UMARJO9/StudioLite/releases/latest).

| System | File | What to do |
| --- | --- | --- |
| **macOS** 11+, Apple Silicon and Intel | `…-macos.dmg` | Drag StudioLite to Applications |
| **Windows** x64 | `…-windows-x64.zip` | Unzip and open `StudioLite.exe` |
| **Linux** x64 | `…-linux-x64.tar.gz` | Extract and run `./StudioLite` |

The app is not signed with a developer certificate, so your system will warn you on first launch:

- **macOS:** System Settings → Privacy & Security → Open Anyway;
- **Windows:** More info → Run anyway.

You need:

- the Android SDK with `platform-tools`, plus the `emulator` package if you use emulators;
- git;
- a JDK (the one bundled with Android Studio works too);
- a project with `gradlew`.

These are usually found automatically. If not, set the paths in the settings (the gear icon at the top).
The Android SDK and a JDK can be downloaded there too. Emulator images are not in the list yet: use Android Studio for them.

## Getting started

1. Open your project folder.
2. Click **Trust project**. Builds and chat execute code from the project, so they stay disabled until you do.
3. Pick a device and press **Run**.

| Keys | Action |
| --- | --- |
| `Shift` `Shift` | Search the project |
| `⌘B` / `Ctrl+B` | Show or hide the file tree |
| `⌘,` / `Ctrl+,` | Settings |

## What changes in your project and on your phone

- **Reading HTTPS and profiling screens** add files to `src/debug`, only when you click the button and after showing
  you the list. They are not included in release builds.
- **Tests** are run with a Gradle init script from StudioLite's own folder: the project's files are not changed.
- **Recording network traffic** temporarily changes the phone's proxy and restores it when you stop. If StudioLite
  crashes, the proxy is restored the next time you start it with the phone connected.
- **The certificate** for reading HTTPS is created on your computer, and its key never leaves it.

## Limitations

- Files are read-only.
- StudioLite is developed on macOS. You may run into rough edges on Windows and Linux; please report them in
  [Issues](https://github.com/UMARJO9/StudioLite/issues).
- The inspector cannot see apps that bypass the system proxy (Flutter apps, for example) or connections
  with a pinned certificate.
- Release builds are signed only if signing is configured in the project itself.

## Development

All you need is [Rust](https://www.rust-lang.org/tools/install):

```sh
cargo run --release           # build and run
cargo test                    # tests, including clicks through the UI
./package-macos.sh            # StudioLite.app and .dmg
```

| Folder | Contents |
| --- | --- |
| `src/ui` | the interface, built with [egui](https://github.com/emilk/egui) |
| `src/model` | app state and actions |
| `src/backend` | git, Gradle, adb, files, proxy, chat |
| `src/text` | text parsing and highlighting, protocols |

To release a version, change the number in `Cargo.toml`, describe it in [CHANGELOG.md](CHANGELOG.md) and push
a `vX.Y.Z` tag: the builds for all systems and the release are created automatically.

## License

[MIT](LICENSE)
