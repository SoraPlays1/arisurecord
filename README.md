# Arisuviewer

Shows your capture card's picture and sound on your PC, and nothing else. It is a lightweight alternative to opening OBS just to play a console on your monitor or show it to friends in Discord.

- Starts in the best 60 fps mode your card offers, with low delay
- Plays the card's own sound through your Windows default output
- Comes back by itself when the card or your headphones reconnect
- Keeps sound in step with the picture instead of letting it fall behind
- Can sharpen the picture, change its colors, or make it look like an old TV
- Updates itself with one click

It does not record, broadcast to Twitch or YouTube, or add overlays.

## Run it

You need Windows 10 or 11 and a capture card that Windows sees as a camera, which includes most USB cards.

### Download

Get `Arisuviewer.exe` from the [latest release](https://github.com/SoraPlays1/arisuviewer/releases/latest) and double-click it. There is nothing to install.

Windows may warn you the first time, because the app is not signed. Click **More info**, then **Run anyway**.

### Update

When there is a new version, Arisuviewer says so at the top of its window. Click **Update and restart**, and it downloads the new version and opens it. Nothing changes until you click, and **Later** hides the message until the next time you open the app.

To find out, the app asks GitHub for the latest version each time it opens. That request contains the app's version, and nothing about you or your card.

Version 0.2.0 and older cannot update themselves, so download the latest release once.

### Build from source

1. Install [Rust](https://rustup.rs). If it offers to install the Visual Studio C++ Build Tools, accept.
2. Clone this repository into a short path such as `C:\src`. Microsoft's linker fails on very long paths.
3. In the cloned folder, run:

   ```powershell
   cargo run --release
   ```

The finished program is `target\release\arisuviewer.exe`. It is a single file that you can copy anywhere.

## Use it

Move the mouse to see the controls. From left to right they choose the card, the picture mode and the sound input, then effects, mute, volume and full screen.

| Key | Action |
|---|---|
| F11 or double-click | Full screen on or off |
| Esc | Leave full screen |
| M | Mute |
| E | Effects on or off |

### Change how the picture looks

Click **Effects** and pick a look: **Crisp**, **Vivid**, **Cinematic**, **Dreamy** or **Retro TV**. Move the sliders to adjust it or to make your own. The app remembers your choice, and friends in Discord see it too.

These effects work like ReShade's, but they are built in, so ReShade presets cannot be loaded. ReShade effects that need depth, such as added shadows, are not possible with a capture card, because it only sends the finished picture.

### Show it in Discord

In a call, choose **Share Your Screen**, pick the **Arisuviewer** window rather than the whole screen, and leave sound sharing on.

Friends hear what Arisuviewer plays, so muting Arisuviewer probably mutes it for them too.

## If something is wrong

| Problem | Try this |
|---|---|
| "Another program is using…" | Close OBS or any other app showing the card. |
| "The card's sound is muted in Windows" | Click **Unmute**. |
| Black picture from a PlayStation | Turn off HDCP in the console's HDMI settings. |
| "Arisuviewer can't update itself in this folder" | Move `Arisuviewer.exe` to your Desktop, open it there and try again. |
| The card is not in the list | Unplug it and plug it back in. Some older internal cards use their own drivers and [are not supported](docs/adr/0002-media-foundation-only.md). |

To check a card in detail, close Arisuviewer and run `cargo run --release --example check`.

## Make a release

1. Raise `version` in `Cargo.toml`.
2. Run `.\release.ps1`. It tests and builds the app into `dist\`. Try that copy.
3. Commit, and write what is new in `dist\notes.md`.
4. Run `.\release.ps1 -Publish`. Everyone is offered the update the next time they open the app.

## Licence

[MIT](LICENSE)
