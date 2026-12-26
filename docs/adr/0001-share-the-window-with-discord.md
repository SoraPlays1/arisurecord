# Share the window with Discord, not a virtual webcam

Friends watch by the user sharing the Viewer window in Discord, so the app has no Discord-specific code. The alternative was to appear as a webcam, but a webcam carries no sound, and missing sound is one of the main reasons this app replaces OBS.

## Consequences

- The app must play the card's sound itself, because Discord picks up sound from the program that owns the shared window.
- Full screen must be borderless, because Discord cannot share exclusive full screen.
