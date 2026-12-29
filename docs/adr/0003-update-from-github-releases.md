# Update from GitHub releases, after one click

The app looks for a new version when it opens, by reading `update.json` from the latest GitHub release. It downloads and replaces itself only when the user clicks, because the app is usually showing a game that a restart would interrupt.

We read the file through GitHub's download links instead of its API. The API allows 60 requests an hour for each internet connection, and we ran out of them on an ordinary home connection.

## Consequences

Copies in use keep asking the same address. Moving the repository somewhere that does not forward, or releasing without `Arisurecord.exe` and `update.json`, leaves them unable to update.

Versions up to 0.10 were called Arisuviewer. They ask at the repository's old address, which GitHub forwards for as long as nobody makes a new repository called `arisuviewer` there, and they download `Arisuviewer.exe`. So each release also has the same program under that name.

The checksum catches damaged downloads, not a hostile release. Whoever controls the GitHub account can send an update to every user, so that account needs two-factor sign-in. Signing releases would remove that risk, at the cost of a key that must never be lost.
