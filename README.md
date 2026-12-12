# 💿 Puirkle CD Burner

Paste YouTube links, they become MP3s, press **Burn**. Windows only.

## Use it

1. Run `puirkle-cd-burner.exe`. The first time, it sets up its built-in downloader
   (yt-dlp + FFmpeg, about 160 MB, one time only). Nothing else needs installing.
2. Paste YouTube links into the box: one, many, or a whole playlist. They start downloading right away.
   You can also add your own songs: **🎵 Add MP3 files…** or drag MP3 (or M4A, WAV, FLAC) files onto the window.
   Your own files are never deleted by clean up.
3. Put a blank disc in the burner. The app shows what's in the drive (CD-R, DVD-R…) and how much it holds.
4. Choose **🎵 Audio CD** (plays in any CD player, 80 min, CD-R only) or
   **📁 MP3 disc** (about 120 songs on a CD-R; needs a car stereo that plays MP3).
5. Press **🔥 Burn**. If songs are still downloading, it waits and burns automatically when they're done.

## Made for the car 🚗

- **🎵 Audio CD** plays in every car stereo. **📁 MP3 disc** fits about 120 songs on one CD-R, if your stereo plays MP3.
- Songs are saved as constant 192 kbps MP3 with ID3v2.3 tags, which car stereos read best.
- **Even volume** (on by default) makes every song equally loud, so you don't have to adjust the volume while driving.
- Discs are burned at 16x and closed, which car players read more reliably.
- **💿 Check CD** reads the disc in the drive and tells you if it's finished (closed), how many songs it has and how long each is.
- The app warns you if the disc in the drive is a DVD or a CD-RW, because many car players can't read those. Use a **CD-R**.

## Thai / ภาษาไทย

The app switches to Thai automatically when Windows is set to Thai. Use the **🌐** button at the top right to switch languages.
Thai song titles display correctly.

แอปจะเป็นภาษาไทยอัตโนมัติถ้า Windows ตั้งเป็นภาษาไทย หรือกดปุ่ม **🌐** มุมขวาบนเพื่อสลับภาษา

## Storage

**Auto clean up** (on by default) deletes the burned songs' MP3s and temporary files once the burn succeeds.
**🗑 Clean up** deletes all saved MP3s at any time. Leftover files from interrupted burns are removed when the app starts.

## If a burn fails

The error now says which step failed and gives its error code. Press **🔍 Check burner**: it tests the drive and disc
without writing anything, and **📋 Copy** copies the result so you can send it.
If a burn stopped at the very end, **🔍 Check burner** offers **✔ Finish disc** to close the CD without burning again.
Every burn is logged to `%LOCALAPPDATA%\PuirkleCDBurner\burn-log.txt`.
From a terminal, `PuirkleCDBurner.exe --check` prints the same check.

## When the disc is full

The bar at the bottom fills up as you add songs. It turns yellow at 90% and red when full.
When a song won't fit you get a **"Disc is full!"** popup, a warning sound and a flashing taskbar button.
Songs that don't fit are marked ⛔ and left off the disc. From the popup you can remove them
or switch to an MP3 disc, which fits about 6× more.

The limit follows the disc that's actually in the drive. With no disc in, it assumes an 80-minute / 700 MB CD-R.

## Where things go

- MP3s: `%USERPROFILE%\Music\PuirkleCDBurner` (**📂 Open MP3 folder**). Songs you already downloaded are reused unless they were cleaned up.
- Built-in tools: `%LOCALAPPDATA%\PuirkleCDBurner\tools`. yt-dlp updates itself each launch, so YouTube keeps working.
- Want it fully offline? Put `yt-dlp.exe`, `ffmpeg.exe` and `ffprobe.exe` next to the app (or in a `tools\` folder beside it) and those get used instead.

Burning uses IMAPI2, the CD/DVD engine built into Windows.

Only download music you have the right to copy.

## 💾 Puirkle USB Music (second app)

The same idea for a USB flash drive instead of a disc (`usb\`). Songs go **straight onto the drive**.

1. Plug in the USB drive. Folders that already have music on it show up on the left, with their songs.
2. Make new folders with **➕ Folder** (for example *Rock*, *ลูกทุ่ง*). Rename ✏ or delete 🗑 them.
3. Pick a folder and paste YouTube links (or **🎵 Add MP3 files…** / drag files in). Each song is saved into that folder
   on the drive as soon as it finishes downloading, and the copy on the PC is deleted.
4. Move songs to another folder with **📁** (or tick several and use **📁 Move to ▾**), reorder them with ⬆⬇, or delete them.
5. Press **⏏ Eject** before unplugging.

Songs are saved as `E:\Rock\001 - Song.mp3`, `002 - …`: 192 kbps CBR MP3 with ID3v2.3 tags, even volume if ticked.
Reordering renumbers the folder's files so the car plays them in that order. Files that aren't music are never touched.
If no drive is plugged in, songs still download and are saved to the next drive you plug in.
The app warns when the songs won't fit, when the drive isn't FAT32 (many car stereos need FAT32), and when a folder has more than 255 songs.

## Installer

`dist\PuirkleCDBurner-Setup.exe` and `dist\PuirkleUSBMusic-Setup.exe` each carry their app inside them. Double-click it and press **Install**.
It installs only for the current user, so there's no admin prompt. It goes to `%LOCALAPPDATA%\Programs\PuirkleCDBurner`
and adds Start-menu and desktop shortcuts plus an entry in **Settings → Apps** for uninstalling.
Uninstalling keeps your MP3s.

- Silent install: `PuirkleCDBurner-Setup.exe --silent`
- Silent uninstall: `uninstall.exe --uninstall --silent`

## Build

```powershell
.\build-installer.ps1
```

This builds both apps, then an installer for each, into `dist\`. `cargo test` runs the disc-capacity tests.
The logo concepts and icon source live in `branding\` (`make_concepts.py` regenerates them).
