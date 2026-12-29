# Capture Card Viewer

A lightweight Windows app that shows a capture card's live picture and sound on the user's own screen, so it can be watched there and shown to friends in Discord. It exists because OBS is too heavy and unreliable for that one job.

## Language

**Capture Card**:
Any device that turns another machine's video output into a picture and sound this PC can receive. The app is meant for any such card, not one model.
_Avoid_: Webcam, camera, video device

**Feed**:
The live picture and sound arriving from one Capture Card, treated as a single thing.
_Avoid_: Stream, source, input

**Viewer**:
The window that shows the Feed on the user's own screen.
_Avoid_: Preview, projector, player

**Effect**:
One change to how the Feed's picture looks, such as sharpness or glow, with a strength the user sets. It never changes the sound.
_Avoid_: Filter, shader, reshade

**Look**:
A named set of Effect strengths that the user can pick in one click.
_Avoid_: Preset, theme, profile

**Camera**:
The picture of the player that is shown together with the Feed. It is either a webcam or a Model.
_Avoid_: Facecam, overlay

**Model**:
An animated character that stands in for the player, sent by another program such as VTube Studio. Everything around it is see-through.
_Avoid_: Avatar, sprite

**Layout**:
A picture made by the user that surrounds the Feed. The Feed always adjusts itself to the Layout, never the other way around.
_Avoid_: Scene, overlay, theme, skin

**Opening**:
A see-through window in a Layout. The largest one is for the Feed, and the Camera can go in another.
_Avoid_: Hole, slot, cutout

**Place**:
One of nine spots where the user can put the Camera with one click: the corners, the edges and the middle. The user can also drag the Camera to any other spot, which is then not a Place.
_Avoid_: Position, anchor

**Sticker**:
A picture the user puts on top of everything else in the Viewer, such as a logo or a drawing. The user decides where it goes and how large it is. The app's menu simply calls it a picture, because the user does too.
_Avoid_: Overlay, image, source, widget

**Clip**:
A video file with sound that the user keeps of a Subject. It is either recorded from start to stop, or saved afterwards from the last moments. A Clip of the Viewer never shows the app's own menus.
_Avoid_: Recording, capture, replay, VOD

**Subject**:
What a Clip shows and lets people hear: the Viewer, a whole screen, or one window of another program.
_Avoid_: Source, target, input

**Voice**:
What the user says into their microphone. It goes into a Clip on top of the Subject's sound, unless the user leaves it out. The Viewer never plays it, so it is not part of a Share.
_Avoid_: Mic, commentary, talkback

**Share**:
Showing the Viewer to other people in a Discord call. It is not a Clip and not a public broadcast.
_Avoid_: Stream, broadcast, go live
