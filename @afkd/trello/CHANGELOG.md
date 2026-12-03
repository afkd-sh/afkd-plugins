# Changelog

## 0.21.0

- A card a service parked is no longer claimed again from its `claim_from` list until a
  human answers it. The list scan now steps over a badged card nobody has answered since
  its park, silently and leaving the `Awaiting Reply` badge and the `[afkd-park]` marker on,
  whichever service parked it and with or without `discuss_with`. Before, a service without
  `discuss_with` claimed its own parked card again on the next poll, asking the same
  question each time. The parked sweep stays the one path that takes an answered card back.
  Dragging an unanswered parked card into `claim_from` no longer re-claims it.
