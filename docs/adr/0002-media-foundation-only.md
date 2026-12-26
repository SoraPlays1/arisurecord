# Read cards through Media Foundation only

Windows has two camera systems: Media Foundation and the older DirectShow, which OBS uses. We support only Media Foundation. It covers USB cards that work without their own driver, which is most cards people buy today, and one well-tested path matters more here than reaching every card.

## Consequences

Some older cards, mostly internal ones with their own drivers, appear only in DirectShow and will not show up in the app. Supporting them means writing a second capture path, not extending this one.
