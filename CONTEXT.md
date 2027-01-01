# Arisurecord

A lightweight Windows app that shows a capture card's live picture and sound on the user's own screen, so it can be watched there and shown to friends in Discord. In place of the card it can show something else on the PC, and it records and edits Clips of what it shows. It exists because OBS is too heavy and unreliable for that one job.

## Language

**Capture Card**:
Any device that turns another machine's video output into a picture and sound this PC can receive. The app is meant for any such card, not one model.
_Avoid_: Webcam, camera, video device

**Feed**:
The live picture and sound arriving from one Capture Card, treated as a single thing.
_Avoid_: Stream, source, input

**Exhibit**:
What the Viewer shows: the Feed, a whole screen, one window of another program, or nothing while the card is off. A screen or a window plays its own sound, so the Viewer only plays the sound of a Feed.
_Avoid_: Source, input, scene

**Inset**:
A second Exhibit in a small box on top of the first one, such as a whole screen next to the Feed. The user decides where it goes and how large it is, and can let the two change places. The app's menu simply calls it the second picture.
_Avoid_: Picture-in-picture, overlay, source

**Viewer**:
The window that shows the Exhibit on the user's own screen.
_Avoid_: Preview, projector, player

**Effect**:
One change to how the Exhibit's picture looks, such as sharpness or glow, with a strength the user sets. It never changes the sound.
_Avoid_: Filter, shader, reshade

**Look**:
A named set of Effect strengths that the user can pick in one click.
_Avoid_: Preset, theme, profile

**Theme**:
The colors of the app's own windows, cards and menus: light, dark, or chosen by the user. It never changes the Exhibit or how a menu is arranged.
_Avoid_: Look, skin, mode, style

**Camera**:
The picture of the player that is shown together with the Exhibit. It is either a webcam or a Model.
_Avoid_: Facecam, overlay

**Model**:
An animated character that stands in for the player, sent by another program such as VTube Studio. Everything around it is see-through.
_Avoid_: Avatar, sprite

**Layout**:
A picture made by the user that surrounds the Exhibit. The Exhibit always adjusts itself to the Layout, never the other way around.
_Avoid_: Scene, overlay, theme, skin

**Opening**:
A see-through window in a Layout. The largest one is for the Exhibit, and the Camera can go in another.
_Avoid_: Hole, slot, cutout

**Place**:
One of nine spots where the user can put the Camera with one click: the corners, the edges and the middle. The user can also drag the Camera to any other spot, which is then not a Place.
_Avoid_: Position, anchor

**Sticker**:
A picture the user puts on top of everything else in the Viewer, such as a logo or a drawing. The user decides where it goes and how large it is. The app's menu simply calls it a picture, because the user does too.
_Avoid_: Overlay, image, source, widget

**Clip**:
A video file with sound that the user keeps. It is recorded from start to stop, saved as a Replay, or made in an Edit. A Clip of the Viewer never shows the app's own menus.
_Avoid_: Recording, capture, VOD

**Replay Buffer**:
The last moments of a Subject, always held ready while the user has it on. Nothing of it is kept until the user saves a Replay.
_Avoid_: Instant replay, history, cache

**Replay**:
A Clip saved from the Replay Buffer, so it shows what happened before the user asked for it.
_Avoid_: Highlight, moment

**Magic Words**:
Words that the user has chosen and says out loud to get a Clip without touching anything. Saying them either saves a Replay, or starts and ends a recording.
_Avoid_: Voice command, hotword, trigger, prompt, Voice

**Library**:
The page with all of the user's Clips, where they are watched, renamed, deleted and edited.
_Avoid_: Gallery, collection, media

**Edit**:
What the user wants to make out of one or more Clips: Pieces, one after the other, and Extras. It only describes the result. Saving it makes a new Clip and never changes the old ones.
_Avoid_: Project, sequence, composition

**Piece**:
A part of one Clip in an Edit, with its own beginning, end and loudness. Splitting makes two Pieces out of one.
_Avoid_: Segment, cut, scene

**Extra**:
Something an Edit adds to its Pieces for a time: text, a picture, or a sound such as music.
_Avoid_: Overlay, effect, Sticker

**Subject**:
What is recorded into a Clip: the main screen unless the user chooses otherwise, another screen, the Viewer, or one window of another program, each with its sound. It does not depend on the Exhibit.
_Avoid_: Source, target, input

**Voice**:
A sound that goes into a Clip on top of the Subject's own: a microphone, the Desktop, or a single program. Each has its own volume, and the user can add, remove or leave out any of them. The Viewer never plays a Voice, so it is not part of a Share.
_Avoid_: Source, track, channel

**Filter**:
What is left out of a microphone before it goes into a Clip: noise, everything while nobody speaks, or whatever is too quiet. It only changes sound, and only in Clips, so a Share and Magic Words are not affected.
_Avoid_: Effect, noise cancellation, noise gate, sensitivity

**Desktop**:
The Voice with everything the PC plays, such as friends in a Discord call or music. It leaves out whatever is in the Clip already, so nothing is heard twice.
_Avoid_: System sound, loopback, PC audio

**Share**:
Showing the Viewer to other people in a Discord call. It is not a Clip and not a public broadcast.
_Avoid_: Stream, broadcast, go live
