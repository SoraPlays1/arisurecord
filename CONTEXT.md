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

**Share**:
Showing the Viewer to other people in a Discord call. It is not recording and not a public broadcast.
_Avoid_: Stream, broadcast, go live
