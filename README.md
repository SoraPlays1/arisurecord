# Arisurecord

<img src="assets/logo.png" alt="The Arisurecord logo, a pixel art girl with long blond hair and a rabbit-ear bow" width="128">

Shows your capture card's picture and sound on your PC. It is a lightweight alternative to opening OBS just to play a console on your monitor or show it to friends in Discord.

- Starts in the best 60 fps mode your card offers, with low delay
- Plays the card's own sound through your Windows default output
- Can show a whole screen or any open program instead of the card, or together with it
- Comes back by itself when the card or your headphones reconnect
- Keeps sound in step with the picture instead of letting it fall behind
- Can sharpen the picture, change its colors, or make it look like an old TV
- Shows your webcam or VTube Studio model with the game, and fits the game into your own stream layout
- Lets you put your own pictures on the screen, such as a logo or a drawing
- Records clips of the game, a whole screen or any window, with your voice and your friends' voices
- Keeps the last moments ready in a replay buffer, so you can save something great after it happened
- Takes a clip when you say your own magic words, such as "Alice, clip that"
- Leaves typing, fans and other noise around your microphone out of your clips
- Has a library where you watch your clips, trim and cut them, put them together, and add text, pictures and music
- Lets you choose your own keys
- Updates itself with one click

It does not broadcast to Twitch or YouTube.

Arisurecord was called Arisuviewer up to version 0.10. Your settings, layouts, pictures and clips come along.

## Run it

You need Windows 10 or 11 and a capture card that Windows sees as a camera, which includes most USB cards.

### Download

Get `Arisurecord.exe` from the [latest release](https://github.com/SoraPlays1/arisurecord/releases/latest) and double-click it. There is nothing to install.

Windows may warn you the first time, because the app is not signed. Click **More info**, then **Run anyway**.

### Update

When there is a new version, Arisurecord says so at the top of its window. Click **Update and restart**, and it downloads the new version and opens it. Nothing changes until you click, and **Later** hides the message until the next time you open the app.

To find out, the app asks GitHub for the latest version each time it opens. That request contains the app's version, and nothing about you or your card.

Version 0.2.0 and older cannot update themselves, so download the latest release once.

If you update from Arisuviewer, the file on your PC keeps the name `Arisuviewer.exe`. You can rename it when the app is closed.

### Build from source

1. Install [Rust](https://rustup.rs). If it offers to install the Visual Studio C++ Build Tools, accept.
2. Clone this repository into a short path such as `C:\src`. Microsoft's linker fails on very long paths.
3. In the cloned folder, run:

   ```powershell
   cargo run --release
   ```

The finished program is `target\release\arisurecord.exe`. It is a single file that you can copy anywhere.

## Use it

The controls lie at the bottom of the window as three playing cards:

- **Picture:** what to show, a second picture, the picture mode, your camera, layout and pictures, and the effects.
- **Sound:** the game, your microphone, and everything else you hear. The hearts show how loud each one is. Click the speaker or the microphone to switch it off, move the slider to change its volume, and click the wheel for its settings.
- **Controls:** recording and what to record, the replay buffer, a button that starts and stops the capture card, the library, the settings and full screen.

In a narrow window you see one card at a time. Click a title to switch.

Full screen shows nothing but the picture, also when you move the mouse. The keys below still work there. Press Esc to get the controls back.

A very small window has no room for both, so there the controls lie on top of the picture and only show while you move the mouse.

### Keys

| What it does | Key | In any program |
|---|---|---|
| Start recording, or stop and save | R | Ctrl+Shift+F9 |
| Save the replay | C | Ctrl+Shift+F10 |
| Replay buffer on or off | | |
| Mute the game | M | |
| Effects on or off | E | |
| Full screen on or off | F11 | |
| Capture card on or off | G | |
| Swap the two pictures | X | |
| Open the library | L | |
| Open the settings | O | |
| Play or pause, while editing a clip | Space | |
| Split the clip | S | |
| Delete what is selected | Delete | |
| Undo and redo | Ctrl+Z and Ctrl+Y | |

You can change all of these. Click **Settings** on the Controls card, then **Keys**, click a key and press the new one. The first four, the capture card and the one that swaps the pictures can also have a key that works while you are in any other program. **Reset all keys** brings back the ones above.

Two things always work: double-click the picture for full screen, and press Esc to go back.

### Dark mode and your own colors

Click **Settings** on the Controls card, then **Theme**.

- **Light:** bright playing cards on a blue floor.
- **Dark:** the same cards at night, which is easier on your eyes in a dark room.
- **My own colors:** choose the color of the background, the cards, their borders, the titles, the text, the buttons and what is chosen. They start as the colors you had before. If some text would be hard to read on your colors, Arisurecord makes it lighter or darker by itself.

To start over, click **From light** or **From dark**. If you change your mind before you close the settings, **Bring mine back** undoes that. Your own colors stay saved while you use another theme.

A theme only changes Arisurecord itself. The picture of your game keeps its colors.

### Show a screen or a program instead of the card

Open the list next to **Show** on the Picture card and choose a capture card, a whole screen or an open program. Your camera, layout, pictures and effects stay on top of whatever you choose.

- When you close the program, Arisurecord waits for it and shows it again as soon as it is back.
- A minimised window cannot be shown. It may be behind other windows, though.
- A screen or a program already plays its own sound on your PC, so Arisurecord does not play it a second time. It is in your clips all the same.
- When you show the screen that Arisurecord is on, it shows itself again and again. Move it to another screen, or choose a single program.

### Show the card and your screen together

Open the list next to **Also show** on the Picture card and choose a whole screen or an open program. It appears in a box on top of your game, and friends in Discord and your clips see both.

- Drag the box to where you want it, and drag its corners to change its size.
- Click the arrows next to **Also show**, or press X, to swap the two pictures. The game goes into the box, and your screen becomes the large picture. This works during a recording too.
- To go back to one picture, choose **Nothing**.

You keep hearing the game, whichever of the two is larger. What your screen or the other program plays gets into your clips through **Desktop** on the Sound card. Friends who watch the Arisurecord window in Discord only hear the game.

Put Arisurecord on another screen than the one it shows. Otherwise it shows itself again and again. With a single screen, choose a program instead, or [record the whole screen](#record-your-whole-screen-with-the-game-on-it).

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

Click **Record my whole screen** on the Controls card. The clip shows everything on your main screen, whether the capture card is on or off. The buttons below it choose something else:

- **Picture:** only what Arisurecord shows, with your camera, layout and pictures, but without the menus. It has the sound of what it shows, even while you have the game muted.
- **Main screen:** everything you see on your main screen, with everything your PC plays.
- **Other…:** another screen, or a single window such as your browser, with the sound of its program.

The settings have the same choice. Click **Settings**, then **Clips**, and look for **What clips show**. It counts for every clip, whether you record, save a replay or say your magic words.

#### Record your whole screen with the game on it

1. Put the Arisurecord window on your main screen.
2. Click **Capture card: off** to start the capture card, unless it is on already. The key for it is G.
3. Click **Record my whole screen**.

The clip shows your screen the way you see it. In full screen it shows only the game. When you press the Windows key or open another program, that is in the clip too, with the game behind or next to it. You can turn the capture card on and off during the recording.

A clip of a screen also shows your private messages and everything else that appears there. Use **Picture** when you only want the game.

#### Choose what is heard in clips

Two sounds are added to each clip. Each has its own volume on the Sound card:

- **Microphone:** your voice.
- **Desktop:** your friends in Discord, music, and everything else your PC plays. Nothing is in a clip twice, even when the clip has some of these sounds already.

Click the microphone or the speaker of a sound to leave it out. You can do that during a recording too. Tell your friends that their voices are in your clips before you share them.

Click **Add a sound…** for another microphone or for a single program. To have only your friends without the rest of your PC, switch **Desktop** off and add **Discord**. A program appears in the list while it plays sound. To remove a sound, click its wheel, then **Remove**.

Arisurecord listens to your microphone the whole time it is open, so that the hearts always show how loud you are. What it hears is only kept while you record or while the replay buffer is on. Click the microphone to switch it off. A Bluetooth headset is different: its microphone makes everything sound like a telephone, so Arisurecord only listens to it while you make clips or while it listens for your magic words.

The added sounds only go into clips. Arisurecord never plays them, so friends in Discord hear you through Discord alone.

#### Leave the noise around you out of clips

Click **Filter** next to your microphone on the Sound card.

- **Leave out noise:** **Less noise** takes out steady noise, such as a fan, and is on from the start. **Only my voice** also makes your clips silent while you don't speak, so typing and mouse clicks are gone between your words. Choose **Off** if you sing or play an instrument.
- **Leave out quiet sounds:** drag the heart to the right to leave out people further away, a TV, or friends on your speakers. The hearts turn gray while something is left out. Speak as quietly as you ever do: if they stay gray then, drag it back a little.
- **Hear how I sound:** speak for five seconds, and Arisurecord plays it back as it would be in a clip. Then choose something else and click **Hear it again** to compare. It is never saved.

Three things to know:

- While you speak, steady noise is gone too, but loud typing can still be heard under your words.
- Somebody who is as loud as you are in your microphone cannot be left out. If your friends come from your speakers, use headphones.
- The filter is only for clips. Discord has a noise filter of its own, in its voice settings. Arisurecord still listens to everything for your magic words.

#### Record or save a replay

There are two ways to make a clip, and you can use both at the same time:

- **Record:** press R to start, and R again to stop and save.
- **Replay buffer:** click **Replay: off** to turn it on. From then on, Arisurecord keeps the last moments in memory. When something good happens, press C, and it is saved from before you pressed the key. Until then, nothing is written to your disk.

#### Take clips with your voice

1. Click **Settings** on the Controls card, then **Voice**.
2. Turn on **Listen for my magic words**.
3. Write down what you want to say, such as "Alice, clip that". Two or three words that you never say otherwise work best.
4. Say them. When the settings show "I heard you!", they work.
5. Choose what happens when you say them. **Save what just happened** makes a clip of the last moments and turns the replay buffer on. **Start or stop recording** starts a recording, and ends it when you say them again.
6. Choose what the clip shows: one of your screens, only Arisurecord, or one window.

Then close the settings and play. Arisurecord can be behind your game or minimised. You hear two quiet notes when it has heard you, and the bar at the bottom says what it is listening for.

- If it often misses you, choose **Roughly**. If it takes clips that you did not ask for, choose **Exactly**, or longer words.
- It uses the speech recognition that is part of Windows. That works without the internet, and nothing you say leaves your PC. English is there on most PCs. For other languages, add their speech pack in Windows under **Settings > Time & language > Language & region**.
- It listens to the microphone from your Sound card, even while you leave that microphone out of your clips. If you have more than one, it uses the first that is switched on.
- Anyone your microphone can hear can say the words too, including friends on your speakers.

#### Choose the video type, the quality and the folder

Click **Settings** on the Controls card.

| Setting | Choices |
|---|---|
| Video type | **MP4** plays everywhere. **MKV** still plays if your PC crashes during a recording, but Discord does not play it in the chat. **MOV** is for video programs on a Mac. |
| Quality | **Small files**, **Normal**, **High** or **Best**. The settings say how much room a minute takes, which is up to 112 MB with Normal. |
| Pictures per second | 30 or 60 |
| Where clips are saved | The **Arisurecord** folder inside your Videos folder, or any other. Replays can have their own folder. |
| How much the replay buffer keeps | From 15 seconds to 5 minutes. The longer it is, the more memory it needs. |

Clips are at most 2560 × 1440 large.

### Watch and edit your clips

Click **Library** on the Controls card. It shows all your clips, with the newest first. Click the picture of a clip to watch it, or **Edit** to change it. You can also rename clips there, or delete them, which moves them to the Windows Recycle Bin. A recording goes on while the library is open.

In the editor, the timeline at the bottom shows your clip from left to right:

- **Trim:** drag the start or the end of the clip.
- **Cut something out:** click the moment where it starts and click **Split**. Do the same where it ends. Then click the part in between and press Delete.
- **Put clips together:** click **+ Clip**, or tick several clips in the library and click **Edit clips together**. Drag them into the right order in the timeline.
- **Add text, pictures or music:** click **+ Text**, **+ Picture** or **+ Music**. Drag text and pictures to their place in the picture, and drag their corners to change their size. Drag their ends in the timeline to choose when they are there.
- **Change the loudness:** click a clip or music in the timeline and move the slider.

**Save as new clip** writes a new file with the video type and quality from the settings. The clips you started with never change. If you leave without saving, your work waits in the library as **Not saved yet**.

To edit a video from somewhere else on your PC, click **Edit another video…**. It can be anything that Windows can play.

### Show it in Discord

In a call, choose **Share Your Screen**, pick the **Arisurecord** window rather than the whole screen, and leave sound sharing on. Friends see the controls too. To show them only the game, use full screen.

Friends hear what Arisurecord plays, so muting Arisurecord probably mutes it for them too. When Arisurecord shows a screen or a program instead of the card, they see it but do not hear it.

## If something is wrong

| Problem | Try this |
|---|---|
| "Another program is using…" | Close OBS or any other app showing the card. |
| "The card's sound is muted in Windows" | Click **Unmute**. |
| "Your capture card has stopped sending sound" | Unplug the card's USB cable and plug it back in. The card itself has stopped, so restarting the app does not help. |
| Black picture from a PlayStation | Turn off HDCP in the console's HDMI settings. |
| "Arisurecord can't update itself in this folder" | Move `Arisurecord.exe` to your Desktop, open it there and try again. |
| VTube Studio does not appear | Turn on Spout2 in VTube Studio. On a laptop with two graphics chips, make both programs use the same one in **Settings > System > Display > Graphics**. |
| My model has a colored background | In VTube Studio, choose the **Color Picker** background and turn on **Transparent in capture**. |
| The game goes on top of my layout | The picture has no see-through window. Save it as a PNG with the game's area erased. |
| My friends are not in my clips | Watch the hearts next to **Desktop** while they speak. If it is switched off, click its speaker. |
| My voice is not in my clips | Speak and watch the hearts next to **Microphone**. If they stay dark, check the microphone's own mute button, or click the wheel and choose another microphone. |
| Noise or other people are in my clips | Click **Filter** next to your microphone, choose **Only my voice**, and drag the heart under **Leave out quiet sounds** to the right. |
| Parts of my voice are missing in my clips | Click **Filter** next to your microphone. Drag the heart under **Leave out quiet sounds** to the left, or choose **Less noise**. |
| "Windows is blocking your microphone" | In Windows, open **Settings > Privacy & security > Microphone** and allow desktop apps to use it. |
| My headset sounds worse while I record | Many Bluetooth headsets do that while their microphone is in use. Choose another microphone, or leave yours out. |
| The game is not in a clip of my screen | Arisurecord has to be on the screen that you record, and it must not be minimised. If you muted the game, its sound is missing too. |
| The game echoes in my clips | Your microphone hears your speakers. Wear headphones. |
| A program is black in Arisurecord or in a clip | Some programs, such as film services, do not allow it. |
| A clip of a window has no sound, or **Desktop** stays silent | Older versions of Windows 10 cannot tell programs apart. Install the Windows updates, or record the whole screen instead. |
| There is a yellow line around a window or screen while it is recorded | Windows 10 draws it to show that something is being recorded. |
| It does not hear my magic words | Open **Settings**, then **Voice**, and say them. If the hearts stay dark, choose another microphone on the Sound card. If they light up, choose **Roughly** or other words. |
| "Windows has no speech recognition on this PC yet" | In Windows, open **Settings > Time & language > Language & region** and add English with its speech pack. |
| Ctrl+Shift+F9 or Ctrl+Shift+F10 does nothing | Another program uses the same keys. Click **Settings**, then **Keys**, and choose others. |
| "This clip can't be read" | Windows cannot play that video, or the file is damaged. If it plays in another program, save it there as an MP4. |
| The card is not in the list | Unplug it and plug it back in. Some older internal cards use their own drivers and [are not supported](docs/adr/0002-media-foundation-only.md). |

To check a card in detail, close Arisurecord and run `cargo run --release --example check`. Add `-- --device "NAME"` to check a webcam.

## Make a release

1. Raise `version` in `Cargo.toml`.
2. Run `.\release.ps1`. It tests and builds the app into `dist\`. Try that copy.
3. Commit, and write what is new in `dist\notes.md`.
4. Run `.\release.ps1 -Publish`. Everyone is offered the update the next time they open the app.

## Licence

[MIT](LICENSE)

The microphone's filter uses the neural network of [RNNoise](https://gitlab.xiph.org/xiph/rnnoise) through [nnnoiseless](https://github.com/jneem/nnnoiseless), under [its own licence](docs/rnnoise-licence.txt).
