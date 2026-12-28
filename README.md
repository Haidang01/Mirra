<div align="center">

<img src="images/icon.png" width="128" alt="Mirra icon">

# Mirra

**See and control your iPhone on a Windows PC, without a cable.**

Picture and sound come over AirPlay. Mouse and keyboard go over Bluetooth.<br>
No jailbreak, no app on the iPhone, free.

**[Download for Windows](https://github.com/Haidang01/Mirra/releases/latest)**

[Features](#features) · [Install](#install) · [First connection](#first-connection) · [Shortcuts](#shortcuts) · [Troubleshooting](#troubleshooting) · [Build from source](#build-from-source)

</div>

---

| Start | Waiting for the iPhone | Connected | Settings |
| :---: | :---: | :---: | :---: |
| <img src="images/start.png" width="200" alt="Start screen"> | <img src="images/waiting.png" width="200" alt="Waiting for the iPhone"> | <img src="images/connected.png" width="200" alt="iPhone connected"> | <img src="images/settings.png" width="200" alt="Settings page"> |

## Features

**Picture and sound**
- Shows the iPhone screen in an iPhone-shaped window that you can resize freely.
- Plays iPhone sound on the PC, with volume and speaker choice in the app.
- Keeps text readable when the window is small.

**Control**
- Tap, drag, scroll, and pinch with the mouse.
- Home, app switcher, lock, and volume buttons.
- Type from the PC keyboard, including Vietnamese (Telex or VNI).
- Paste text from the PC to the iPhone with `Ctrl+V`.

**Notifications and files**
- Shows the name, model, iOS version and battery of the connected iPhone.
- Shows iPhone notifications on Windows. Click one to open its app on the iPhone. In **Settings**, turn them off, or choose **Custom** to pick the apps that may notify, blur the text or the sender of an app until the pointer is on the notification, hide all texts, or move them to another place on the screen.
- Sends photos and files both ways over Wi-Fi, through a page that Mirra opens in Safari on the iPhone. Drop files on the iPhone window, or open **Send and receive files**.

**Connection**
- One **Connect** button; the app shows the remaining steps.
- A 4-digit PIN the first time, so other people on your network cannot mirror to your PC by mistake.
- A paired iPhone reconnects over Bluetooth by itself. If the picture drops, the app tells you and waits for the iPhone. Turn on *Get the picture automatically* in Settings and Mirra starts the mirroring itself; it asks you once where the Screen Mirroring button is.
- Works on some Wi-Fi networks that block device discovery, because the PC also sends its address over Bluetooth.
- Keeps the iPhone from locking itself while mirroring, until you have not used it from the PC for 30 minutes.

**Updates**
- Tells you when there is a new version. One click downloads it, replaces the old one, and opens Mirra again. Settings and paired iPhones stay.

**Look**
- Vietnamese and English, dark and light.
- The window looks like your iPhone: its size, buttons and corners follow the model, and you pick its color.
- An optional glass style for the app.

## Requirements

| | You need |
| --- | --- |
| PC | 64-bit Windows 11 with Wi-Fi and Bluetooth. The glass style needs version 22H2 or later |
| iPhone | Tested with an iPhone 14 Pro Max on iOS 26.2. Other models and versions have not been tested |
| Network | The iPhone and the PC on the same Wi-Fi network, able to reach each other |

You do not need an account, a paid Windows video extension, or Developer Mode on the iPhone.

## Install

1. Open the [latest release](https://github.com/Haidang01/Mirra/releases/latest) and download the file ending in **`-setup.exe`**.
2. Open it and follow the steps. It installs for your Windows account only and does not need an administrator.
3. Windows may show "Windows protected your PC", because the installer is not signed. Choose **More info**, then **Run anyway**.

To use Mirra without installing it, download the **`-portable.zip`** file, extract it, and open `mirra.exe`.

Mirra starts in Vietnamese. For English, open **Cài đặt > Ngôn ngữ > English**.

**Updating:** when a new version is out, Mirra shows an **Update** button on its start page. You never have to remove the old version. Version 0.0.1 does not have the button yet: quit it, then open the new installer once. With the portable version, copy the new files over the old ones.

To remove Mirra, use **Settings > Apps** in Windows. Your settings stay in `%LOCALAPPDATA%\Mirra` until you delete that folder.

## First connection

1. Put the iPhone and the PC on the **same Wi-Fi network** and turn on **Bluetooth** on both.
2. On the iPhone, turn on **Settings > Accessibility > Zoom**. You do not have to zoom in; the iPhone needs this setting to accept touches from the PC.
3. Open Mirra and click **Connect**. If Windows Firewall asks, choose **Allow** for the kind of network you are on.
4. On the iPhone, open **Settings > Bluetooth** and choose your PC.
5. On the iPhone, swipe down from the top-right corner, tap **Screen Mirroring**, choose **Mirra**, and enter the 4-digit code shown on the PC.

After that, click **Connect** on the PC and choose **Mirra** under Screen Mirroring on the iPhone. To skip that step too, turn on *Get the picture automatically* in Settings.

Once connected, the main window hides and only the iPhone stays on the screen. To change settings, right-click the iPhone's screen for Mirra's menu (**Keep on top** pins the iPhone above other windows), or click the Mirra icon next to the clock. Closing the main window does not disconnect the iPhone; to quit, right-click the icon.

**Typing Vietnamese:** on the iPhone, add the **Vietnamese Telex** layout for the hardware keyboard, and keep Mirra set to Telex (the default). Press `Ctrl+Space` to switch the iPhone keyboard when you want to type English.

## Shortcuts

These work while the iPhone window is selected.

| Action | Key or mouse |
| --- | --- |
| Tap, drag | Left button |
| Scroll | Wheel |
| Pinch to zoom | `Ctrl` + wheel |
| Mirra's menu, with Keep on top | Right button (can be changed in Settings) |
| Home Screen | `Esc`, middle button, or `Ctrl+Shift+H` |
| App switcher | `Ctrl+Shift+A` |
| Lock | `Ctrl+Shift+L` |
| Volume up, down | `Ctrl+Shift+↑`, `Ctrl+Shift+↓` |
| Switch the iPhone keyboard | `Ctrl+Space` |
| Paste text from the PC | `Ctrl+V` |
| Select all, undo, redo | `Ctrl+A`, `Ctrl+Z`, `Ctrl+Y` |
| Resize the window | `Ctrl` `+`, `Ctrl` `-`, or drag an edge |
| Move the window | Drag the iPhone frame, or `Alt` + drag |
| Rotate 90° | `Ctrl+Shift+R` |
| Look at the phone from all sides | `Shift` + drag (iPhone 14 Pro Max only for now) |
| Keep the window on top | `Ctrl+Shift+T` |
| Take a screenshot | `Ctrl+Shift+S` (saved in `Pictures\Mirra`) |
| Show picture statistics | `Ctrl+Shift+F` |
| Close the iPhone window | `Ctrl+Q` |

## Known limits

- **The iPhone must stay unlocked.** AirPlay stops sending the picture when it locks.
- **The first connection of an iPhone is by hand.** After that you start Screen Mirroring on the iPhone, or let Mirra tap it for you (off by default). The tapping has only been tried on one iPhone model.
- **Mirra only controls the iPhone it knows.** To use another one, choose **Forget iPhone** in Settings first.
- **Text cannot be copied from the iPhone to the PC** over Bluetooth.
- **Protected video** in some apps may appear black.
- **Telex also changes English words**, for example "test" becomes "tét". Switch the keyboard with `Ctrl+Space`.
- Touches land in the wrong place while the iPhone is zoomed in with Zoom.
- Landscape, long pastes, and pasted emoji have not been tested well.

## Troubleshooting

| Problem | What to do |
| --- | --- |
| The iPhone does not list **Mirra** | Check that both devices are on the same Wi-Fi. Pair Bluetooth first, then open Screen Mirroring again. Allow Mirra through Windows Firewall |
| There is a picture but no control | Check that the iPhone is connected to the PC over Bluetooth and that **Zoom** is on |
| Vietnamese comes out as "ve62 chu7a" | Choose **Telex** in Mirra's settings and the **Vietnamese Telex** layout on the iPhone |
| Touches land in the wrong place | Return the iPhone to its normal size: double-tap with three fingers |
| Something else | In Mirra, open **Settings** and run the PC check, or [report the problem](https://github.com/Haidang01/Mirra/issues) |

The log is in `%LOCALAPPDATA%\Mirra\logs\mirra.log`. Look through it before you share it.

## Privacy

- Picture, sound, and typing go directly between the iPhone and the PC, not through a server.
- Files also go directly between the two, but not encrypted. Their page has an address that is hard to guess, is only open while you use it, and closes after 30 unused minutes. Use it on Wi-Fi you trust.
- For notifications, Mirra asks the App Store for the name and icon of each app, once per app. Apple only gets the app's identifier, never the notification.
- Twice a day while it runs, Mirra asks GitHub for the newest version. GitHub sees your IP address, as with any web page, and nothing about you or your iPhone. You can turn this off at the end of **Settings**.
- Settings, pairing keys, and the list of apps that have notified stay in `%LOCALAPPDATA%\Mirra`. If you delete `airplay_pairing.json` there, every iPhone has to enter the PIN again.
- No ads and no data collection.

## Build from source

You need:

- [Rust](https://rustup.rs) with the `x86_64-pc-windows-gnu` target (the version is in `rust-toolchain.toml`).
- [MSYS2](https://www.msys2.org) UCRT64 with `gcc`, `binutils`, and `make`. Put `C:\msys64\ucrt64\bin` first in `PATH`; otherwise linking can fail with `ld returned 116`.
- For the bundled decoder: the [FFmpeg 7.1.6](https://ffmpeg.org/releases/) source in `.tools/ffmpeg-src/ffmpeg-7.1.6` and [NASM 3.02](https://www.nasm.us) in `.tools/nasm/nasm-3.02`.
- For the installer: [Inno Setup 6](https://jrsoftware.org/isinfo.php).

**1. Build the decoder** (in an MSYS2 UCRT64 shell):

```bash
scripts/build-ffmpeg-libs.sh
scripts/build-ffmpeg-dll.sh
```

**2. Test, build, and package the app** (in PowerShell):

```powershell
.\scripts\release.ps1 -RequireInstaller
```

The installer and the portable ZIP are written to `dist`.

To work on the code:

```powershell
cargo test --locked --workspace --target x86_64-pc-windows-gnu
cargo clippy --locked --workspace --all-targets --target x86_64-pc-windows-gnu
```

Cargo never deletes old build output. `scripts\build.ps1` runs any cargo command and then removes the copies it replaced, for example `.\scripts\build.ps1 test --workspace`.

## Command line

`mirra.exe` opens the app when you give it no command. Some useful commands:

| Command | What it does |
| --- | --- |
| `mirra demo` | Opens the iPhone window with a sample picture; no iPhone needed |
| `mirra doctor` | Checks the PC; add `--fix` to repair what can be repaired |
| `mirra bluetooth-check` | Checks whether this PC can control an iPhone over Bluetooth |
| `mirra connect --bluetooth` | Connects without a cable from the command line |
| `mirra airplay` | Receives the picture only, without control |
| `mirra --help` | Lists every command |

Mirra also has a USB route for iOS 27 and later and a WebDriverAgent mode. Both are for advanced users and have not been fully tested. The USB route may need Apple's Developer Disk Image: set `MIRRA_DDI_LOCAL_DIR` to a folder with your own copy, because Mirra does not include or download it.

## Project layout

| Folder | Contents |
| --- | --- |
| `crates/mirra-cli` | Entry point and command line; connects the other parts |
| `crates/mirra-window` | App interface and the iPhone window, drawn on the GPU |
| `crates/mirra-video` | AirPlay receiver, video and audio decoding |
| `crates/mirra-input` | Bluetooth control, Vietnamese typing, pasting |
| `crates/mirra-ios` | Cable connection and file transfer |
| `crates/mirra-diagnostics` | Checks used by `mirra doctor` |
| `crates/mirra-core` | Shared settings, types, and error messages |
| `crates/mirra-tui` | Dashboard for the terminal |
| `third_party/shairplay` | AirPlay library, with changes for Mirra |
| `scripts`, `packaging` | Build, packaging, installer, and license checks |

## License

Mirra is available under the [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) license, whichever you prefer. Keep both files when you share it.

Some parts have their own licenses:

- `third_party/shairplay`: LGPL-3.0 or later. Its FairPlay code is not a clean-room implementation; its author explains the [open questions](third_party/shairplay/docs/fairplay-provenance.md).
- FFmpeg (`mirra_ffmpeg.dll`): LGPL-2.1 or later. You can replace it with your own build.
- IceScreen Touch (touch over Bluetooth): MIT.

The full list is in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt), and the license texts are in [packaging/licenses](packaging/licenses).

iPhone, iOS, and AirPlay are trademarks of Apple Inc. Mirra is an independent project and is not made or endorsed by Apple.
