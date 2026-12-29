# Changelog

## 0.25.2

- A claim comment whose delete failed is deleted on the next poll. When Trello did not answer
  the delete of a claim the plugin gave up, after a lost race, a failed read or a release,
  the comment stayed and every service stepped over the card for an hour. The plugin now
  remembers it, in `dropped-claims/` in its state directory, so a restart keeps it, and each
  poll tries the delete again before it searches for a card.
- A release with no record of its claim now deletes only claims that have gone an hour
  unrenewed. It deleted every claim of the token's member but its own process's, which on
  a board that two machines share could be the live claim of the other. So a fresh claim
  left by the process before a restart now ages out.

## 0.25.1

- A card that afkd handed back before its run started keeps its list and its place. A service
  that stopped or reloaded after it claimed a card, but before the run began, moved the card
  to the bottom of the list it was claimed from as if the run had crashed, so it lost its turn
  although nothing had run on it. Only its claim comment is deleted now. A parked card claimed
  again outside `claim_from` still goes to the first `claim_from` list, and a card whose run
  crashed, whose `on_claim` failed or whose finish was given up on still goes to the bottom.

## 0.25.0

- `trello.cards` takes any `limit` of 1 or more, and so does the skill's `cards.py --limit`.
  Both read the whole board, past Trello's 1000 cards, but refused a `limit` over 1000, so a
  config could not read every card of a larger list and was not told that some were left out.
  A `limit` past the board's size gives every card. `trello.comments` keeps 1 to 1000.

## 0.24.2

- A request that could not be sent is tried again. One failed name lookup or refused
  connection failed a `trello.Account` call, and the run with it. A request Trello never got,
  since the lookup or the connection failed, is now sent again on every verb, `POST` too,
  until the call's deadline. One whose connection breaks or times out once made is sent
  again at most eight times, on every verb but `POST`, which Trello may already have carried
  out. The waits are one second, doubling, ten at most. The service's own requests are not
  tried again for either. So that none is sent twice, a `trello.Account`'s `POST` no longer
  follows a redirect: the call is refused with it.
- The HTTP library, ureq, moves from 3.4 to 3.6, which changes three things:
  - TLS uses aws-lc-rs in place of ring, and offers a post-quantum key exchange.
  - The TLS handshake is part of the connection, so it has the five seconds a connection has,
    and one that fails is a connection that failed.
  - A user name or password in `HTTPS_PROXY` and its like is percent-decoded, so a literal
    `%` in one is written `%25`.

## 0.24.1

- A 429 is tried again after ten seconds at most, whatever wait Trello's headers name. Some
  429s name the database's ten-minute limit beside the token's ten seconds, even with nearly
  all of the first left. The plugin took the longest, which is more than a call's 585 seconds,
  and refused the call at once. A claim refused so could leave its comment on the card, which
  kept every service off the card for an hour.

## 0.24.0

- `trello.create_card` and `trello.update_card` take a named `after`, a card's id or short
  link: the card lands right below that card in the list it is made in or moved to, with a
  `pos` between it and the card below it, or last when it is last. `after` and `at` together
  are refused (`create_card: at and after cannot both be given`), and so is an `after` card
  that is not an open card of that list (`create_card: card <after> is not in the list the
  card goes to`); nothing is made or moved. `create_card`'s `at` no longer declares the
  default `Bottom`, which would have been bound into every call and refused `after`: a card
  with neither is still made at the bottom. The `create_card.py` and `update_card.py` skill
  scripts take `--after CARD`; given with `--at`, they exit 2.

## 0.23.0

- **Breaking:** the `trello.Card` handle has no `description` field any more. It has
  `description_file` and `comments_file` in its place, both `str?`: the absolute paths of
  `description.md`, which holds the card's whole description byte for byte, and
  `comments.json`, which holds its comments oldest first, under the plugin's state directory
  at `cards/<card id>/`. A claim and `trello.card` write them, each read rewrites them, and
  they stay after the run; `trello.cards`, the writes and an afkd that sends no state
  directory give `nil`. Both read every comment, paging past Trello's 1000. A claim that
  cannot write them is given back and the beat is idle, and `trello.card` returns an `.err`.
  A config that compared a description now compares `card.description_file`'s text.
- A claim hands the run both files as `task/description.md` and `task/comments.json`, and the
  brief ends with a section that says so, so the agent reads as much of either as it wants.
- A description is never cut to fit afkd's 64 KiB plugin line again, since no reply carries
  it. Before, `trello.card` and a claim cut the description field to fit and said so in the
  log (`the description field of Re7bJz1g was cut to fit afkd's 64 KiB plugin line`), so a
  config that compared a description between two reads saw a change that never happened. A
  brief that is still cut, when afkd sends no state directory or the file cannot be written,
  now says that the whole description and comments are in the two files.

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
