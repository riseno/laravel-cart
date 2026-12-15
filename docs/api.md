# laravel-cart reference

The [README](../README.md) is the guide; this is the lookup. Every item here has a doc comment with
an example: `cargo doc --open --all-features --features laravel/database-sqlite`.

- [The prelude](#the-prelude)
- [Setup](#setup)
- [Settings](#settings)
- [Carts](#carts)
- [Lines](#lines)
- [Buyables](#buyables)
- [Totals, prices and checkout](#totals-prices-and-checkout)
- [Stock](#stock) (`inventory`)
- [Discounts](#discounts) (`discount`)
- [Shipping](#shipping) (`shipping`)
- [Organizations](#organizations) (`organization`)
- [Testing your app](#testing-your-app)
- [Errors](#errors)
- [Tables](#tables)
- [Limits](#limits)
- [Testing the crate](#testing-the-crate)

## The prelude

`use laravel_cart::prelude::*;` brings `Cart`, `CartLine`, `Buyable`, `Totals`, `PriceChange`,
`Checkout`, `Merge`, `Lowered`, `CartServiceProvider`, `CartConfig`, `Error`, the `CartError` checks, `Item`, and
laravel-currency's `Currency` and `Money`. The sibling packages' types come from their own crates:
`laravel_inventory::{HoldsStock, InventoryError, Variant}`, `laravel_discount::DiscountError`,
`laravel_shipping_calculator::Address`.

## Setup

```rust,ignore
CartServiceProvider::new()                       // migrations, the error rendering, the `web` middleware, cart:prune
    .buyable::<B: Buyable>()                     // a kind of yours, so a cart can find it again
    .user::<U: Authenticatable>()                // the app's user, so a cart follows the login
```

- Register laravel-currency's provider for the visitor's currency, and with a feature, its
  package's provider, each before the cart's: `InventoryServiceProvider`, `DiscountServiceProvider`
  or `ShippingServiceProvider`.
- Each sibling an app names is a direct dependency, at the cart's version, so there's one of each:

  | Crate | Line | For |
  | --- | --- | --- |
  | laravel-currency 0.1.1 | `laravel-currency = "0.1"` | `CurrencyServiceProvider`, `Rounding` |
  | laravel-inventory 0.1.0 | `laravel-inventory = "0.1"` | `inventory` |
  | laravel-discount 0.1.0 | `laravel-discount = "0.1"` | `discount` |
  | laravel-shipping-calculator 0.1.0 | `laravel-shipping-calculator = "0.1"` | `shipping` |
  | laravel-organization 0.2.2 | `laravel-organization = "0.2"` | `organization` |
- `Item` and, with `inventory`, laravel-inventory's `Variant` are buyables already.
- Without `.user::<U>()`, every visitor is a guest.
- A call without the cart's provider is refused with `Config`: "CartServiceProvider isn't
  registered: add providers.add(CartServiceProvider::new()) to the application".
- `cart:prune` is scheduled hourly, so the app needs the scheduler's cron entry.

## Settings

| Variable | Default | What it sets | Out of range |
| --- | --- | --- | --- |
| `CART_KEEP_DAYS` | `30` | How many days a cart nobody changes is kept, and a checked-out one after checkout: 1 to 365 | Boot fails: "CART_KEEP_DAYS is 0: give 1 to 365, such as 30" |
| `CURRENCY_DEFAULT` | `USD` | laravel-currency's: a new cart's currency outside a request, or without a visitor's currency | `Config`: "CURRENCY_DEFAULT is \"XX\": give an ISO 4217 code, such as USD" |
| `INVENTORY_HOLD_MINUTES` | `15` | laravel-inventory's: how long a cart's hold lasts; each change holds again | laravel-inventory's |

```rust,ignore
Application::configure().with_config(|config, _env| {     // src/app.rs, over the variable
    config.section_mut::<CartConfig>().keep_days = 7;
})
```

## Carts

```rust,ignore
Cart::current() -> Cart                          // in a web request: the visitor's, merged in on login
Cart::for_user(id: impl Display) -> Cart         // anywhere: the user's open cart, or a new one, unsaved
cart.merged() -> Option<Merge>                   // what this request's merge on login changed

cart.add(&buyable, quantity) -> CartLine         // a PendingAdd: .options([("size", "M")]) before the await
cart.set_quantity(line, quantity) -> ()          // 0 removes the line
cart.remove(line) -> ()
cart.clear() -> ()
cart.reprice() -> Vec<PriceChange>               // each buyable found again, and its price saved
cart.totals() -> Totals
cart.checkout(async |checkout: Checkout| ..) -> T

cart.line(id) -> Option<&CartLine>               // these read the cart in memory
cart.count() -> i64                              // the units
cart.subtotal() -> Result<Money, Error>
cart.is_empty() -> bool
```

The async calls return `laravel::Result`; each saves when it's awaited, in one transaction, and
then `cart.lines` is what's saved.

| Field | Type | |
| --- | --- | --- |
| `id` | `i64` | 0 until its first line |
| `organization_id` | `i64` | 0 without `organization` |
| `user_id` | `Option<String>` | none for a guest |
| `currency` | `Currency` | the visitor's when it's made; it doesn't change |
| `codes` | `Json<Vec<String>>` | the discount codes, in capitals |
| `shipping_option` | `Option<String>` | the chosen option's id |
| `checked_out_at` | `Option<Timestamp>` | set by checkout |
| `created_at`, `updated_at` | `Timestamp` | `updated_at` is the last change, which pruning reads |
| `lines` | `HasMany<CartLine>` | oldest first |

- **A guest's cart** is found by a 40-character token in their session (`laravel-cart.token`),
  kept there once the cart is saved; the cart keeps only its SHA-256. A look at an empty cart
  writes no cart and puts nothing in the session; the `web` group's session and `XSRF-TOKEN`
  cookies are the framework's.
- **The merge on login**, in the first `Cart::current()` after it: a line both carts have keeps the
  larger quantity and the newer price; a guest's line in another currency is priced again in the
  user's, or dropped when its buyable is gone; past 250 lines the guest's newest are dropped; an
  empty user cart takes the guest's currency and codes. With `inventory`, the quantities are then
  lowered to the stock left, newest line first. A merge that fails is logged at `warn` and tried
  again on the next request. In the request that merged, `cart.merged().await` is a `Merge`, to
  tell the customer: its `lowered`, each a `Lowered { line, title, from, to }` (`to` is 0 for a
  line taken out), and its `dropped`, the guest's `CartLine`s not merged. It's `None` in any
  other request; there's no event.
- **Pruning**: `cart:prune` deletes, 500 at a time, the open carts not changed for
  `CART_KEEP_DAYS` and the checked-out ones that long after checkout, each only if its
  `updated_at` is still what it read, and prints "Deleted 8 carts.". With `inventory` it gives the
  carts' holds back; with `organization` it deletes every organization's.

## Lines

| Field | Type | |
| --- | --- | --- |
| `id` | `i64` | |
| `cart_id`, `organization_id` | `i64` | |
| `buyable_type`, `buyable_id` | `String` | the buyable's `KIND` and id, so a cart finds it again |
| `sku`, `title` | `String` | as the buyable had them at the add or the last reprice |
| `options` | `Json<BTreeMap<String, String>>` | the same options are the same line |
| `tags` | `Json<Vec<String>>` | for laravel-discount |
| `quantity` | `i64` | |
| `unit_price` | `Money` | the price it was added at, until a reprice |
| `weight_grams` | `Option<i64>` | for laravel-shipping-calculator |
| `created_at`, `updated_at` | `Timestamp` | |

`line.total() -> Result<Money, Error>` is the quantity times the unit price.

## Buyables

```rust,ignore
pub trait Buyable: Send + Sync + Sized + 'static {
    const KIND: &'static str;                    // kept as buyable_type: up to 64 characters
    fn buyable_id(&self) -> String;              // kept as buyable_id: up to 64 characters
    async fn title(&self) -> laravel::Result<String>;
    async fn price(&self, currency: Currency) -> laravel::Result<Money>;   // in the cart's currency
    async fn find_buyable(id: &str) -> laravel::Result<Option<Self>>;      // None: it's gone
    fn sku(&self) -> String { self.buyable_id() }
    fn tags(&self) -> Vec<String> { Vec::new() }
    fn weight_grams(&self) -> Option<i64> { None }
}
```

`price` is asked for in the cart's currency: keep a price in one and convert it,
`Money::of(&self.price, "USD")?.convert(currency, Rounding::Up).await?.money`, or refuse the
others. A price in another currency than the cart's is `Money`, and one below zero is `Invalid`
("This item can't be bought right now."). A kind not registered with `.buyable::<B>()` is
`UnknownBuyable`.

## Totals, prices and checkout

| Type | Fields |
| --- | --- |
| `Totals` | `subtotal`, `discount` (zero without `discount`), `shipping: Option<Money>` (none without `shipping` or an option), `total`. `Serialize`. |
| `PriceChange` | `line`, `title`, `was`, `now`. `Serialize`. |
| `Checkout` | `cart` (closed, with its lines), `totals`; with `discount`, `pricing`; with `shipping`, `shipment: Option<Shipment>` and `shipping: Option<ShippingOption>`. |

`checkout` works in one transaction, tried again on a deadlock, on the cart as it's saved, so a
line merged in on another server is checked too. It checks, in order: the cart is still open
(`Closed`); each line's buyable is there (`Unavailable`) and at the line's price (`PricesChanged`,
with the new prices saved); the cart has lines (`Empty`); with `discount`, each code still applies
(its error, and the code taken off). Then it holds its stock again with `inventory`, and with
`shipping` finds the chosen option again for the lines as they're saved, and checks that a line
with a weight has an address (`AddressMissing`) and an address has an option chosen
(`ShippingNotChosen`). It closes the cart, prices it, quotes the
chosen option again with `shipping` (`OptionGone`), and calls the closure. An error from the
closure rolls it all back.

## Stock

With `inventory`, `Cart` is laravel-inventory's `HoldsStock`, and `Variant` is a `Buyable`.

| Call | |
| --- | --- |
| `cart.holds()` | the cart's holds, a query |
| `cart.hold_of(&variant)` | its hold of one variant |
| `checkout.cart.transfer_holds_to(&order)` | in checkout's closure: the order takes the holds |

- Each change holds a variant's total across its lines, and gives back the holds of what's no
  longer on a line. Past the stock left it's laravel-inventory's `NotEnoughStock`, and nothing
  changes.
- `Variant`'s kind is `inventory_variants`, its title its product's then its own (`T-shirt / M /
  Red`, or the product's alone for a product with no options), its SKU its own or else its id,
  its price `price.in_currency(currency, Rounding::Up)`, and its weight its own.
- Without `InventoryServiceProvider`, a cart of other buyables holds nothing, and a variant's
  change is `Config`: "InventoryServiceProvider isn't registered, so the cart can't hold its
  variants' stock: add providers.add(laravel_inventory::InventoryServiceProvider::new()) before
  the cart's provider".

## Discounts

With `discount`:

| Call | |
| --- | --- |
| `cart.apply_code(code) -> Pricing` | saved, in capitals, once laravel-discount says the cart can have it, taking off the codes in `pricing.displaced()`; its errors otherwise |
| `cart.remove_code(code) -> ()` | in any case |
| `cart.pricing() -> Pricing` | the codes and the automatic discounts; it reserves nothing |
| `Basket::from(&cart)` | the cart as laravel-discount reads it: lines by SKU with their tags, the codes and the user |
| `order.reserve_discounts(&checkout.pricing)` | in checkout's closure, laravel-discount's |

- A code that stops applying is in `pricing.rejected`, and checkout takes it off and refuses with
  its error.
- With `shipping`, a free shipping code makes the shipment free.
- Without `DiscountServiceProvider`, `pricing`, `apply_code`, `totals` and `checkout` are `Config`:
  "DiscountServiceProvider isn't registered, so the cart can't be priced with its discounts: add
  providers.add(laravel_discount::DiscountServiceProvider::new()) before the cart's provider".

## Shipping

With `shipping`:

| Call | |
| --- | --- |
| `cart.ship_to(Address) -> ()` | saved; clears the chosen option |
| `cart.address() -> Option<Address>` | what `ship_to` saved |
| `cart.shipment() -> Option<Shipment>` | the lines, their weights, the address and the subtotal; none without an address or a line |
| `cart.shipping_options() -> Quotes` | quoted for the shipment, cheapest first |
| `cart.choose_shipping(id) -> ShippingOption` | an `option.id` from `shipping_options()`, found in a fresh quote, and saved; `OptionGone` otherwise |
| `Shipping::confirm(shipment, option)` | in checkout's closure, laravel-shipping-calculator's |

- `shipping_options()` is `Invalid` without an address ("Add a shipping address first.") and
  without a line ("Add an item to your cart first.").
- A change to the lines quotes again and finds the chosen option by its provider, carrier and
  service: its new id is saved in `cart.shipping_option`, and `totals()` has its new price. It's
  cleared when that service isn't offered any more, and kept when the quote fails.
- A cart with a line with a weight checks out only with an address: `AddressMissing` otherwise.
  A cart with no weight, such as of gift cards, checks out with no address.
- A cart with an address checks out only with an option chosen: `ShippingNotChosen` otherwise,
  such as after a new `ship_to`.

## Organizations

With `organization`, `Cart` and `CartLine` are laravel-organization's `#[belongs_to_organization]`
models.

- A cart belongs to the organization current when it was made, 0 outside any. A storefront makes
  its shop current with `shop.make_current()`, before it reads the cart; a job names it with
  `shop.execute(|| Cart::for_user(42))`.
- The package's calls find the current organization's carts alone; a cart or line id of another
  reaches nothing.
- An app's own read goes through the scope: `Cart::scoped()`, `CartLine::scoped()`, with
  `laravel_organization::BelongsToTenant` in scope.

## Testing your app

| Call | |
| --- | --- |
| `Item::new(id, title, price)` | a buyable kept in memory, of kind `items`; give each test ids of its own |
| `.tags([..])`, `.weight_grams(n)` | for discounts and shipping |
| `Item::set_price(id, price)` | the next reprice sees it |
| `Item::remove(id)` | the next reprice is `Unavailable` |
| `cart.assert_has(&buyable, quantity)` | a line of it, with that quantity |
| `cart.assert_missing(&buyable)` | no line of it |
| `cart.assert_count(units)` | the units |
| `cart.assert_subtotal(money)` | |
| `cart.assert_empty()` | |

The assertions read the cart in memory and chain. One that fails says what the cart has: "The cart has 1 of items shirt, not 2. Its lines: ..".

With `organization`, the framework's `assert_database_*` on `carts` and `cart_lines` read outside
any shop, which laravel-organization refuses: wrap them,
`laravel_organization::without_organization_scope(async { app.assert_database_count("carts", 2).await }).await`.

## Errors

`laravel_cart::Error`, inside the `laravel::Error` the calls return. `Display` is for the
developer and says what to do; `message()` is for the customer; `code()` is the JSON `error`.
`Error::from_laravel(&error)` gets it back, for its fields.

| Error | Check | Status | Customer message | What to do |
| --- | --- | --- | --- | --- |
| `NoCurrentCart` | `is_no_current_cart` | 500 | Your cart can't be found right now. | Call `Cart::for_user(id)` outside a web request |
| `LineNotFound { line }` | `is_line_not_found` | 404 | That item isn't in your cart any more. | Read the line ids from `cart.lines` |
| `Closed` | `is_closed` | 409 | This cart has already been checked out or has expired. Please refresh the page. | Get the visitor's cart again with `Cart::current()` |
| `Empty` | `is_empty` | 422 | Your cart is empty. | Add a line before checkout |
| `PricesChanged { changes }` | `is_prices_changed` | 409 | Some prices in your cart have changed. Please check them and try again. | Show the new prices, saved already, and check out again |
| `Unavailable { line, title }` | `is_line_unavailable` | 409 | Shirt is no longer available. | Remove the line with `cart.remove(line)` |
| `AddressMissing` | `is_address_missing` | 422 | Add a shipping address. | Add one with `cart.ship_to(address)` |
| `ShippingNotChosen` | `is_shipping_not_chosen` | 422 | Choose how to ship your order. | Choose an option with `cart.choose_shipping(id)` |
| `UnknownBuyable { kind }` | `is_unknown_buyable` | 500 | Your cart can't be checked right now. | Register the kind with `.buyable::<YourType>()` |
| `Invalid { reason, message }` | `is_invalid_input` | 422 | the reason, such as "A quantity must be at least 1." | Give the argument the message names |
| `Config { setting, message }` | `is_misconfigured` | 500 | The cart isn't set up yet. | Fix the provider or the setting it names |
| `Money(laravel_currency::Error)` | `is_money_refused` | 422 | laravel-currency's | Price in the cart's currency |

- The checks are `CartError`'s, in the prelude. Their names are the cart's own, so they work
  with laravel-inventory's, laravel-discount's and laravel-shipping-calculator's in scope. Those
  three share `is_invalid`, `is_config` and `is_money` among themselves: with two in scope, call
  one by its trait, `DiscountError::is_invalid(&error)`.
- The sibling packages' errors, such as `NotEnoughStock`, `CodeNotFound` and `OptionGone`, pass
  through as theirs.
- Returned from a handler, a 4xx to a request that expects JSON is
  `{"message": .., "error": .., ..fields}`, even with `APP_DEBUG` off, and its developer message
  is logged at `debug`. `Invalid`'s `reason` is the `message`; `Money` has no fields. A 500 is left
  to the framework, as any server error is.

```json
{"message": "Some prices in your cart have changed. Please check them and try again.",
 "error": "prices_changed",
 "changes": [{"line": 3, "title": "Shirt", "was": {"amount": 1900, "currency": "USD"}, "now": {"amount": 2100, "currency": "USD"}}]}
```

## Tables

`laravel migrate` makes them.

`carts`:

| Column | Type | |
| --- | --- | --- |
| `id` | id | |
| `organization_id` | big integer, default 0 | |
| `user_id` | string(64), nullable | indexed |
| `open_key` | string(191), nullable | `user:{id}` or `guest:{token hash}` while open, null once closed |
| `currency` | string(8) | |
| `codes` | json | |
| `shipping_address` | json, nullable | |
| `shipping_option` | string, nullable | |
| `shipping_service` | json, nullable | the chosen option's provider, carrier and service |
| `checked_out_at` | timestamp, nullable | |
| `created_at`, `updated_at` | timestamps | `updated_at` indexed |

Unique: `(organization_id, open_key)`, so a customer has one open cart, however many servers
make it.

`cart_lines`:

| Column | Type | |
| --- | --- | --- |
| `id` | id | |
| `cart_id` | foreign id to `carts`, cascade on delete | |
| `organization_id` | big integer, default 0 | |
| `buyable_type`, `buyable_id` | string(64) | |
| `sku`, `title` | string | |
| `options` | json | |
| `options_key` | string(64) | the SHA-256 of `options` |
| `tags` | json | |
| `quantity` | big integer | |
| `unit_price_amount`, `unit_price_currency` | big integer, string(8) | laravel-currency's `money` |
| `weight_grams` | big integer, nullable | |
| `created_at`, `updated_at` | timestamps | |

Unique: `(cart_id, buyable_type, buyable_id, options_key)`, so one buyable with the same options is
one line.

## Limits

| What | Limit | Past it |
| --- | --- | --- |
| A line's quantity | 1 to 1,000,000,000 | `Invalid`: "A quantity must be at least 1." / "A quantity can't be over 1,000,000,000." |
| Lines in a cart | 250 | `Invalid`: "Your cart is full: remove an item to add another." |
| Options on a line | 20 | `Invalid`: "An item can't have that many options." |
| An option's name, value | 1 to 255 characters, up to 255 | `Invalid`: "An option can't be that long." |
| Codes on a cart | 10 | `Invalid`: "You can't enter more than 10 codes." |
| A user id | 1 to 64 characters | `Invalid`: "Your account can't have a cart." |
| A buyable's kind, id | 64 characters | the database's |
| Tries of a transaction | 5 | the database's error |
| `CART_KEEP_DAYS` | 1 to 365 | boot fails |

## Testing the crate

Each test makes a database of its own. laravel-rust-database 0.3.0 builds only with a driver, so
every command names one.

```sh
# SQLite, as CI's check job runs it
cargo test --features laravel/database-sqlite
cargo test --all-features --features laravel/database-sqlite

# PostgreSQL 16
docker run -d --rm --name cart-pg -e POSTGRES_PASSWORD=password -e POSTGRES_DB=cart -p 5432:5432 postgres:16
TEST_DATABASE_URL=postgres://postgres:password@127.0.0.1:5432/cart \
  cargo test --all-features --features laravel/database-postgres --lib --tests

# MySQL 8.4
docker run -d --rm --name cart-mysql -e MYSQL_ROOT_PASSWORD=password -e MYSQL_DATABASE=cart -p 3306:3306 mysql:8.4
TEST_DATABASE_URL=mysql://root:password@127.0.0.1:3306/cart \
  cargo test --all-features --features laravel/database-mysql --lib --tests
```

CI runs fmt, clippy with `-D warnings` three ways, the tests and the docs on SQLite, and the tests
on PostgreSQL 16 and MySQL 8.4, on every push. `tests/distributed.rs` runs three servers on one
database at once; `tests/shop.rs` runs every feature together.
