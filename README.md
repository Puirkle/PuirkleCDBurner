# 💿 Puirkle CD Burner

Paste YouTube links, they become MP3s, press **Burn**. Windows only.

## Use it

1. Run `puirkle-cd-burner.exe`. The first time, it sets up its built-in downloader
   (yt-dlp + FFmpeg, about 160 MB, one time only). Nothing else needs installing.
2. Paste YouTube links into the box: one, many, or a whole playlist. They start downloading right away.
3. Put a blank disc in the burner. The app shows what's in the drive (CD-R, DVD-R…) and how much it holds.
4. Choose **🎵 Audio CD** (plays in any CD player, 80 min, CD-R only) or
   **📁 MP3 disc** (CD-R holds ~150 songs, DVD-R ~1000; needs an MP3-capable player).
5. Press **🔥 Burn**. If songs are still downloading, it waits and burns automatically when they're done.

## When the disc is full

The bar at the bottom fills up as you add songs. It turns yellow at 90% and red when full.
When a song won't fit you get a **"Disc is full!"** popup, a warning sound and a flashing taskbar button.
Songs that don't fit are marked ⛔ and left off the disc. From the popup you can remove them
or switch to an MP3 disc, which fits about 10× more.

The limit follows the disc that's actually in the drive. With no disc in, it assumes an 80-minute / 700 MB CD-R.

## Where things go

- MP3s: `%USERPROFILE%\Music\PuirkleCDBurner` (**📂 Open MP3 folder**). Songs you already downloaded are reused, not downloaded again.
- Built-in tools: `%LOCALAPPDATA%\PuirkleCDBurner\tools`. yt-dlp updates itself each launch, so YouTube keeps working.
- Want it fully offline? Put `yt-dlp.exe`, `ffmpeg.exe` and `ffprobe.exe` next to the app (or in a `tools\` folder beside it) and those get used instead.

Burning uses IMAPI2, the CD/DVD engine built into Windows.

Only download music you have the right to copy.

## Installer

`dist\PuirkleCDBurner-Setup.exe` is a single file with the app inside it. Double-click it and press **Install**.
It installs only for the current user, so there's no admin prompt. It goes to `%LOCALAPPDATA%\Programs\PuirkleCDBurner`
and adds Start-menu and desktop shortcuts plus an entry in **Settings → Apps** for uninstalling.
Uninstalling keeps your MP3s.

- Silent install: `PuirkleCDBurner-Setup.exe --silent`
- Silent uninstall: `uninstall.exe --uninstall --silent`

## Build

```powershell
.\build-installer.ps1
```

This builds the app, then the installer that carries it, into `dist\`. `cargo test` runs the disc-capacity tests.
The logo concepts and icon source live in `branding\` (`make_concepts.py` regenerates them).
