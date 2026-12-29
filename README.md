# Arisuviewer

<img src="assets/logo.png" alt="The Arisuviewer logo, a pixel art girl with long blond hair and a rabbit-ear bow" width="128">

Shows your capture card's picture and sound on your PC, and nothing else. It is a lightweight alternative to opening OBS just to play a console on your monitor or show it to friends in Discord.

- Starts in the best 60 fps mode your card offers, with low delay
- Plays the card's own sound through your Windows default output
- Comes back by itself when the card or your headphones reconnect
- Keeps sound in step with the picture instead of letting it fall behind
- Can sharpen the picture, change its colors, or make it look like an old TV
- Shows your webcam or VTube Studio model with the game, and fits the game into your own stream layout
- Lets you put your own pictures on the screen, such as a logo or a drawing
- Records clips with sound and your voice, of the game, a whole screen or any window
- Updates itself with one click

It does not broadcast to Twitch or YouTube.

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

Move the mouse to see the controls. They lie at the bottom of the window as three playing cards, and hide again when the mouse rests, so friends in Discord only see the game:

- **Picture:** your capture card, the picture mode, your camera, layout and pictures, and the effects.
- **Sound:** the game and your microphone. The hearts show how loud each one is. Click the speaker or the microphone to switch it off, move the slider to change its volume, and click the wheel to choose another input.
- **Controls:** recording, clips and full screen.

In a narrow window you see one card at a time. Click a title to switch.

| Key | Action |
|---|---|
| F11 or double-click | Full screen on or off |
| Esc | Leave full screen |
| M | Mute |
| E | Effects on or off |
| R | Start recording, or stop and save |
| C | Save what just happened |
| Ctrl+Shift+F9 | The same as R, while you are in any program |
| Ctrl+Shift+F10 | The same as C, while you are in any program |

### Change how the picture looks

Click **Effects** on the Picture card and pick a look: **Crisp**, **Vivid**, **Cinematic**, **Dreamy** or **Retro TV**. Move the sliders to adjust it or to make your own. The app remembers your choice, and friends in Discord see it too.

These effects work like ReShade's, but they are built in, so ReShade presets cannot be loaded. ReShade effects that need depth, such as added shadows, are not possible with a capture card, because it only sends the finished picture.

### Add your webcam or VTube Studio model

1. Click **Camera, layout and pictures** and choose your webcam or **VTube Studio (Spout2)**.
2. Drag the camera to where you want it. It sticks to the edges when it comes close. To jump to a corner, an edge or the middle, click a spot in the small grid instead.
3. Move the **Size** slider. Tick **Keep the camera off the game** if the game should shrink to make room.

The app remembers your camera and turns it on again the next time you open it. Choose **None** to turn it off.

For VTube Studio, turn on **Spout2** in its settings. To see only your model, choose its **Color Picker** background and turn on **Transparent in capture**. Any color works. Other programs that share a picture through Spout2 appear in the same list while they are running.

### Use your own stream layout

Click **Camera, layout and pictures**, then **Add a layout…**, and choose a picture. A PNG of 1920 × 1080 works best, and JPG and WebP work too.

- **With see-through windows:** the game fits itself into the largest one. Your camera goes into the one that is shaped most like a camera, and you can move it to another window or drag it anywhere.
- **Without see-through windows:** the picture becomes the background, with the game on top.

You can add as many layouts as you like and switch between them. To delete one, click the bin next to its name. **Open folder** shows them in Explorer, where you can rename or share them. Moving pictures such as GIFs and videos are not supported.

### Put pictures on the screen

1. Click **Camera, layout and pictures**, then **Add a picture…**, and choose a PNG, JPG or WebP. It appears on top of the game, your layout and your camera.
2. Drag it to where you want it. It sticks to the edges when it comes close.
3. Drag one of its corners to make it smaller or larger, or use its slider in the same menu.

You can add as many pictures as you like. Untick one to hide it, and tick it to bring it back in the same place. When two of them overlap, **Front** puts one on top of the others. To delete one, click the bin next to its name.

Deleted pictures and layouts go to the Windows Recycle Bin, so you can still get them back from there.

A PNG keeps its see-through parts, and the mouse reaches through them to what is behind. A see-through PNG of 1920 × 1080, such as a frame, covers the whole screen from the start.

### Make clips

Click **Clip settings** and choose what to record:

- **Arisuviewer:** the game with your camera, layout and pictures, but without the menus. The sound is the game's, even while you have it muted.
- **A screen:** everything you see on it, with everything your PC plays, including your friends' voices in Discord.
- **A window**, such as your browser: only that window, with only the sound of its program.

Your microphone is added to each of them. To leave it out, click the microphone on the Sound card. You can do that during a recording too.

Arisuviewer only listens to your microphone while it records, while **Keep the last moments ready** is ticked, and while you choose a microphone. Your voice only goes into clips. Arisuviewer never plays it, so friends in Discord hear you through Discord alone.

There are two ways to make a clip, and you can use both:

- **Record:** press R to start, and R again to stop and save.
- **Save what just happened:** tick **Keep the last moments ready** and choose how many seconds. When something good happens, press C, and it is saved from before you pressed the key. Until then, nothing is written to your disk.

Clips are MP4 files in the **Arisuviewer** folder inside your Videos folder. Click **Change folder…** to put them somewhere else. They have up to 60 pictures a second and are at most 2560 × 1440 large. One minute of a busy game takes about 110 MB.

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
| VTube Studio does not appear | Turn on Spout2 in VTube Studio. On a laptop with two graphics chips, make both programs use the same one in **Settings > System > Display > Graphics**. |
| My model has a colored background | In VTube Studio, choose the **Color Picker** background and turn on **Transparent in capture**. |
| The game goes on top of my layout | The picture has no see-through window. Save it as a PNG with the game's area erased. |
| My voice is not in my clips | Speak while you record and watch the hearts next to **Microphone**. If they stay dark, check the microphone's own mute button, or click the wheel and choose another microphone. |
| "Windows is blocking your microphone" | In Windows, open **Settings > Privacy & security > Microphone** and allow desktop apps to use it. |
| My headset sounds worse while I record | Many Bluetooth headsets do that while their microphone is in use. Choose another microphone, or leave yours out. |
| The game echoes in my clips | Your microphone hears your speakers. Wear headphones. |
| A clip of a window is black | Some programs, such as film services, do not allow recording. |
| A clip of a window has no sound | On older versions of Windows 10 one program cannot be heard on its own. Record the whole screen instead. |
| There is a yellow line around a window or screen while it is recorded | Windows 10 draws it to show that something is being recorded. |
| Ctrl+Shift+F9 or Ctrl+Shift+F10 does nothing | Another program uses the same keys. Use R and C in Arisuviewer's window. |
| The card is not in the list | Unplug it and plug it back in. Some older internal cards use their own drivers and [are not supported](docs/adr/0002-media-foundation-only.md). |

To check a card in detail, close Arisuviewer and run `cargo run --release --example check`. Add `-- --device "NAME"` to check a webcam.

## Make a release

1. Raise `version` in `Cargo.toml`.
2. Run `.\release.ps1`. It tests and builds the app into `dist\`. Try that copy.
3. Commit, and write what is new in `dist\notes.md`.
4. Run `.\release.ps1 -Publish`. Everyone is offered the update the next time they open the app.

## Licence

[MIT](LICENSE)
