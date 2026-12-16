# Changelog

## 0.22.0

- `trello.create_card` and `trello.update_card` take a named `after`, a card's id or short
  link: the card lands right below that card in the list it is made in or moved to, with a
  `pos` between it and the card below it, or last when it is last. `after` and `at` together
  are refused (`create_card: at and after cannot both be given`), and so is an `after` card
  that is not an open card of that list (`create_card: card <after> is not in the list the
  card goes to`); nothing is made or moved. `create_card`'s `at` no longer declares the
  default `Bottom`, which would have been bound into every call and refused `after`: a card
  with neither is still made at the bottom. The `create_card.py` and `update_card.py` skill
  scripts take `--after CARD`, not with `--at`.

## 0.21.0

- A card a service parked is no longer claimed again from its `claim_from` list until a
  human answers it. The list scan now steps over a badged card nobody has answered since
  its park, silently and leaving the `Awaiting Reply` badge and the `[afkd-park]` marker on,
  whichever service parked it and with or without `discuss_with`. Before, a service without
  `discuss_with` claimed its own parked card again on the next poll, asking the same
  question each time. The parked sweep stays the one path that takes an answered card back.
  Dragging an unanswered parked card into `claim_from` no longer re-claims it.
