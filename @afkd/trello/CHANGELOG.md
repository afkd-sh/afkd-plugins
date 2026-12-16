# Changelog

## 0.22.0

- A 429 from Trello no longer fails a call. Every request, the trigger's own poll, claim,
  finish and hooks included, is tried again on a 429 for as long as the call lasts, after
  the wait Trello's rate-limit headers name or else one second doubling up to ten. Before,
  the trigger's own client did not retry at all, and the account client gave up after
  eight tries or as soon as a wait passed the call's 45-second budget, so a claim whose
  check and release both got a 429 stayed on the card for an hour with no service holding
  it. Each call may now take 585 seconds, inside afkd's 600-second reply deadline (afkd
  0.2.876 and later; an older afkd ends a call at 60 seconds), and a poll claims only with a
  minute of the call left.

## 0.21.0

- A card a service parked is no longer claimed again from its `claim_from` list until a
  human answers it. The list scan now steps over a badged card nobody has answered since
  its park, silently and leaving the `Awaiting Reply` badge and the `[afkd-park]` marker on,
  whichever service parked it and with or without `discuss_with`. Before, a service without
  `discuss_with` claimed its own parked card again on the next poll, asking the same
  question each time. The parked sweep stays the one path that takes an answered card back.
  Dragging an unanswered parked card into `claim_from` no longer re-claims it.
