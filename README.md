<div align="center">

<img src="package/content/Assets/logo.png" alt="Simbol logo" width="128">

# Simbol

**A light Dynamic-Island-style notch and dock for Windows**

![Windows 10 2004+ | 11](https://img.shields.io/badge/Windows-10%202004%2B%20%7C%2011-0078D4)
![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

</div>

Simbol puts a small pill at the top of your screen. Point at it and it opens into an island with the things you use all day. Move away and it is small again. It is one native Rust program, with no framework and no web view.

## Features

| Tab | What it does |
|---|---|
| Music | Controls whatever plays on your PC, with a seek bar, volume and optional synced lyrics |
| Search | Finds apps, settings, Windows tools and files |
| Calendar & reminders | Type “call mum 6pm” and the island reminds you then; follows online calendars |
| Clipboard | History you can paste, pin, search or drag out |
| Quick Controls | Volume, brightness, Wi-Fi, Bluetooth and more |
| File shelf | Drop files on the island and drag them out somewhere else |
| Tools | Screenshots and file conversion |
| Widgets | Weather, drives and a timer |
| Wallpapers | Pick one, or get a new one every day |
| More | Notes, screen time, notifications, a small task manager and links to AI assistants |

Every tab can be switched off.

**Also included**

- **Dock:** an optional glass dock that replaces the Windows taskbar. It is off by default (**Settings → Taskbar**).
- **File preview:** select a file in File Explorer and press <kbd>Space</kbd>.
- **Popups:** volume, brightness, Caps Lock and new notifications show in the island for a moment.

## Install

Build the installer with GitHub Actions:

1. Fork this repository.
2. Open the **Actions** tab and run the **build** workflow.
3. Download the `Simbol` artifact from the finished run and unzip it.
4. Run `Simbol-Setup.exe`.

## Shortcuts

| Action | Shortcut |
|---|---|
| Search | <kbd>Alt</kbd> + <kbd>Space</kbd> (or <kbd>Ctrl</kbd> + <kbd>Space</kbd>) |
| Screenshot | <kbd>Ctrl</kbd> + <kbd>Print Screen</kbd> (or <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>S</kbd>) |
| Preview a selected file | <kbd>Space</kbd> |

The search and screenshot shortcuts can be changed or turned off in Settings.

## Requirements

- Windows 11, or Windows 10 version 2004 (build 19041) or later
- x64 or ARM64
- Windows 10 draws a see-through tint instead of blur
- Document conversion needs Microsoft Office or LibreOffice
- Weather, wallpapers and lyrics need an internet connection

## Languages

English, Chinese (Simplified and Traditional), French, German, Hebrew, Hindi, Japanese, Korean, Portuguese (Brazil), Russian, Spanish, Turkish and Vietnamese.

## Building from source

You need [Rust](https://rustup.rs) and the Visual Studio C++ build tools.

```powershell
git clone https://github.com/LahThan/Simbol
cd Simbol
cargo test
cargo build --release
```

The app is at `target\release\simbol.exe`.

## Privacy

Simbol has no account, no ads and no tracking. Your data stays on your PC. Full details are in [PRIVACY.md](PRIVACY.md).

## What goes online

| Service | When | What it gets |
|---|---|---|
| [Open-Meteo](https://open-meteo.com) | Widgets tab, after you type a place | That place |
| [Wallhaven](https://wallhaven.cc), [Picsum](https://picsum.photos), [Bing](https://www.bing.com) | Wallpapers tab, and daily if enabled | The section you view |
| [LRCLIB](https://lrclib.net) | Music playing with synced lyrics on | Song title and artist |
| Your calendar service | Every half hour, after you add a calendar link | A request for that calendar |
| Google | When you choose to search the web | The words you typed |
| GitHub | Hourly, if update checks are on (GitHub copy only) | A request for the newest version |

These services also see your IP address.

## Contributing

Bug reports, ideas, translations and code are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) first. See also [Accessibility](ACCESSIBILITY.md), [Security](SECURITY.md) and the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

[MIT](LICENSE) © 2026 LahThan. Third-party logos are covered in [res/brands/LICENSE.txt](res/brands/LICENSE.txt).

Simbol is not made by or affiliated with Microsoft.
