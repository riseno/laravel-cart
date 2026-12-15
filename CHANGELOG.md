# Changelog

## 0.1.0

2026-12-15. The first version: shopping carts for Laravel Rust, a guest's by session and a user's
by login, merged once on login and safe on any number of servers.

- `Cart::current()` finds the visitor's cart, a guest's by a token in their session, and merges a
  guest's cart into their user's on login; `cart.merged()` says what that request's merge lowered
  and dropped. `Cart::for_user(id)` finds a user's in a job or a command.
- `cart.add(&buyable, quantity).options(..)`, `set_quantity`, `remove`, `clear`, each saved in one
  transaction, with the lines, the units and the subtotal read from the cart in memory.
- The `Buyable` trait, with an async `title` and `price`, so a cart holds any of an app's
  products, registered with `CartServiceProvider::new().buyable::<B>()`.
- A line keeps the price it was added at, zero or more; `cart.reprice()` finds each buyable
  again, and `cart.checkout(..)` refuses a changed price or a buyable that's gone, of the lines as
  they're saved, then closes the cart once however many servers check it out, and hands it to the
  closure that makes the order.
- `cart.totals()`: the subtotal, the discount, the shipping and the total.
- Refusals that say what to do next, checked with `is_closed()` and the rest, answering 404, 409
  or 422 with a JSON body a client can show.
- `cart:prune`, scheduled hourly, deletes the carts kept past `CART_KEEP_DAYS`.
- `Item` and `cart.assert_has(..)` and the other assertions, for an app's tests.
- `inventory`: a cart holds its variants' stock, and a merge lowers a line to the stock left. A
  variant's line is titled with its product's title, then its own: `T-shirt / M / Red`.
- `discount`: `cart.apply_code`, which takes off the codes it displaces, `remove_code` and
  `pricing`; checkout takes off a code that stops applying.
- `shipping`: `cart.ship_to`, `address`, `shipping_options` and `choose_shipping`, whose service
  is found again when the lines change; checkout refuses a line with a weight and no address, and
  an address with no option chosen.
- `organization`: each organization's carts are its own.

Not in this version: tax, named carts and wishlists, events, and carts for API clients, found by a
token rather than a session.
