# Audiophile Heaven Video Player on Windows

**Nobody has run it on a real Windows PC yet, with a graphics card and with sound.** We have none. It was built for Windows, then installed, started, updated and removed many times on one of GitHub's Windows machines, which has neither, and there it plays. You may well be the first to see it on a real one: whatever you see, good or bad, [please tell us](https://github.com/audiophileheaven/audiophile-heaven-video-player/issues/new/choose).

Your films and your music are only read, never changed.

## What You Need

Windows 10 or 11 on a 64-bit Intel or AMD processor, and a graphics card with an up-to-date driver (OpenGL 3.3; Dolby Vision 4.2, the picture choice Detail 4.3, the Vision Engine 4.5). It was not tried on ARM processors (Snapdragon laptops).

## Install It

1. Download `Audiophile-Heaven-Video-Player-0.9.0-setup.exe` from the [page of releases](https://github.com/audiophileheaven/audiophile-heaven-video-player/releases) and double-click it. It installs for you alone, asks for no administrator, and does not become your default player: it only appears under "Open with".
2. Windows will warn you, see below.

If you would rather not install anything: download `Audiophile-Heaven-Video-Player-0.9.0-windows-x64.zip`, unpack it, keep its files together, and start "Audiophile Heaven Video Player.exe" in it.

## The Warning

The installer is not signed yet. So Windows cannot tell who made it, and says so in up to two places:

- **Your browser** may hold the download back and say that the file is not commonly downloaded. In Edge: the three dots beside it, "Keep", then "Show more" and "Keep anyway".
- **A blue window, "Windows protected your PC"**: "Microsoft Defender SmartScreen prevented an unrecognised app from starting." It shows only one button, "Don't run". Click **More info**: now it names the file, says "Unknown publisher", and has a second button, **Run anyway**.

Do that only if the file came from the page of releases. To be sure that it is ours, compare its sum: right-click the folder it lies in, "Open in Terminal", then

```powershell
Get-FileHash .\Audiophile-Heaven-Video-Player-0.9.0-setup.exe
```

The long number has to be the one beside its name in `SHA256SUMS` on the page of releases (capitals or not makes no difference). If it is another one, do not run the file, and write to us.

## What Was Never Tried

Because we had no such PC, this is where you help most:

- decoding a film on the graphics card: NVIDIA, AMD or Intel
- real sound: speakers, headphones, Bluetooth, a USB DAC, and changing between them
- the media keys, and the small player that Windows shows beside the volume
- two screens, and scaling (125 %, 150 %, 200 %)
- a computer that goes to sleep and wakes up with a film open

Not there yet: HDR on an HDR screen (such films are shown in ordinary range), updates by itself (a new version is a new installer; it goes over the old one, and your settings stay), and any language but English.

## Tell Us How It Went

[Open an issue](https://github.com/audiophileheaven/audiophile-heaven-video-player/issues/new/choose) or write to audiophileheavenreviews@gmail.com:

1. Your PC in one line: graphics card, Windows 10 or 11, your screens and their scaling.
2. A picture of the information card while a film plays: press **I**, then the Windows key + Shift + S. It says which card is used and how the film is decoded.
3. What you did, what happened, and what you expected.
4. If it closed by itself or could not start: the file `last-fault.txt`. Press the Windows key + R, paste `%LOCALAPPDATA%\audiophile-heaven-video-player`, press Enter. Read it before you send it: the name of the film may be in it.

## Take It Away Again

Windows' settings, Apps, Audiophile Heaven Video Player, Uninstall. (The unpacked folder: delete it.) Your settings stay in `%APPDATA%\audiophile-heaven-video-player`; delete that folder too if you like.

Free software under the GNU GPL, version 3; the licences of its parts are in its folder `licenses`. The source of all of it is in `audiophile-heaven-video-player-0.9.0-windows-sources.tar` on the page of releases.
