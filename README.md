# laravel-cart

Shopping carts for [Laravel Rust](https://github.com/laravel/rust-framework): a cart per visitor
that follows them when they log in, lines that keep the price the customer saw, and a checkout
that hands the cart to your order once, changed safely from many servers at once.

## At a glance

```toml
laravel-cart = "0.4"   # features: inventory, discount, shipping, organization
```

```rust,no_run
# use laravel_cart::prelude::*;
# #[laravel::model::model] #[derive(laravel::auth::Authenticatable)] pub struct User { pub id: i64, pub email: String, #[serde(skip)] pub password: laravel::hash::PasswordHash, #[serde(skip)] pub remember_token: Option<laravel::auth::RememberToken> }
# struct Order;
# impl Order { async fn place(_: Checkout) -> laravel::Result<Self> { Ok(Order) } }
# async fn example(providers: &mut laravel::foundation::Providers, shirt: Item) -> laravel::Result<()> {
providers.add(CartServiceProvider::new().user::<User>());   // src/app.rs; then `laravel migrate`

let mut cart = Cart::current().await?;                     // in a handler: the visitor's, merged in on login
let line = cart.add(&shirt, 2).options([("size", "M")]).await?;   // any Buyable; same options, same line
cart.set_quantity(line.id, 3).await?;                      // 0 removes it
cart.remove(line.id).await?;

for line in cart.lines.iter() {                            // oldest first, at the price it was added at
    println!("{} × {} at {}", line.quantity, line.title, line.unit_price);
}
let totals = cart.totals().await?;                         // subtotal, discount, shipping and total
println!("{} items, {} to pay", cart.count(), totals.total);

match cart.checkout(async |checkout: Checkout| Order::place(checkout).await).await {
    Ok(order) => { /* the cart is closed: take the payment */ }
    Err(error) if error.is_prices_changed() => { /* the new prices are saved: show the cart again */ }
    Err(error) => return Err(error),                       // a JSON client gets {"message", "error"}
}

let cart = Cart::for_user(42).await?;                      // in a job or a command
# Ok(()) }
```

Every type, method, error, setting and table is in the [reference](docs/api.md).

## Contents

- [Install](#install)
- [Find the visitor's cart](#find-the-visitors-cart)
- [Add, change and remove lines](#add-change-and-remove-lines)
- [Sell your own products](#sell-your-own-products)
- [Prices that change](#prices-that-change)
- [Check out](#check-out)
- [Hold stock](#hold-stock)
- [Discount codes](#discount-codes)
- [Shipping](#shipping)
- [Hand it all to the order](#hand-it-all-to-the-order)
- [When a call is refused](#when-a-call-is-refused)
- [Old carts](#old-carts)
- [Test your app](#test-your-app)
- [Organizations](#organizations)
- [What the package decided](#what-the-package-decided)
- [Limits](#limits)
- [Many servers at once](#many-servers-at-once)
- [Testing the crate](#testing-the-crate)

## Install

```toml
[dependencies]
laravel-cart = "0.4"
# with stock, codes, shipping or shops: features = ["inventory", "discount", "shipping", "organization"]
laravel-currency = "0.4"               # CurrencyServiceProvider, the visitor's currency
laravel-inventory = "0.4"              # with `inventory`: InventoryServiceProvider, Variant
laravel-discount = "0.4"               # with `discount`: DiscountServiceProvider, Discount
laravel-shipping-calculator = "0.4"    # with `shipping`: ShippingServiceProvider, Address
laravel-organization = "0.6"           # with `organization`: Organization
```

laravel-cart 0.4 is for Laravel Rust 0.7; 0.3 is for Laravel Rust 0.5, 0.2 for Laravel Rust 0.4
and 0.1 for Laravel Rust 0.3. Laravel Rust 0.4 and later give the remember-me cookie no expiry
date, so a user who signed in with it signs in again once their session expires, and their guest
cart merges on that login as on any other.

An app registers the siblings' providers and names their types, so each crate it uses is a direct
dependency, at the version the cart uses (in brackets), so there's one of each. A feature turns on
the siblings' own `organization` feature too.

```rust,no_run
# use laravel::Application;
# use laravel_cart::prelude::*;
// src/app.rs
Application::configure().with_providers(|providers| {
    providers.add(laravel_currency::CurrencyServiceProvider::new());   // optional: the visitor's currency
    providers.add(CartServiceProvider::new());
});
```

Then `laravel migrate`: the package keeps two tables, `carts` and `cart_lines`. It needs
Laravel Rust 0.7 with a database (SQLite, PostgreSQL or MySQL), sessions on the `web` routes, and
the scheduler's cron entry, as old carts are deleted on a schedule the package registers itself:

```text
* * * * * cd /path/to/your-app && ./your-app schedule:run >> /dev/null 2>&1
```

With a feature, register its package's provider before the cart's: laravel-inventory's,
laravel-discount's or laravel-shipping-calculator's, as their READMEs say. Without it, a call
that needs it says which to add.

## Find the visitor's cart

```rust,no_run
use laravel::http::Json;
use laravel_cart::prelude::*;

// GET /cart, a `web` route: the visitor's cart, a guest's or the logged-in user's
pub async fn show() -> laravel::Result<Json<Vec<CartLine>>> {
    let cart = Cart::current().await?;
    Ok(Json(cart.lines.to_vec()))
}

// In a job, a command or a test: a user's cart by their id
# async fn example() -> laravel::Result<()> {
let cart = Cart::for_user(42).await?;
# Ok(()) }
```

- A guest's cart is found by a token in their session; the cart keeps only its hash. Looking at
  an empty cart writes no cart and puts nothing in the session: a cart is saved by its first
  line. The `web` group's session and `XSRF-TOKEN` cookies are the framework's.
- With `.user::<User>()` on the provider, a logged-in user has one cart on every device, and the
  first `Cart::current()` after login merges the guest's cart into it. A line both have keeps the
  larger quantity and the newer price, not the sum, so a shirt added on the phone and the laptop
  is one shirt. With `inventory`, the merged quantities are lowered to the stock left, newest
  first. A merge that fails is logged and tried again on the next request. In the request that
  merged, `cart.merged().await` says which lines were lowered and which were dropped, so the shop
  can tell the customer.
- A new cart's currency is the visitor's, with laravel-currency's provider registered, or
  `CURRENCY_DEFAULT`; US dollars without the provider. A cart keeps its currency.
- `Cart::current()` outside a web request is `NoCurrentCart`: use `Cart::for_user(id)` there, with
  any id that prints in 1 to 64 characters.

## Add, change and remove lines

```rust,no_run
# use laravel_cart::prelude::*;
# async fn example(shirt: Item, mug: Item) -> laravel::Result<()> {
let mut cart = Cart::current().await?;
let line = cart.add(&shirt, 2).options([("size", "M"), ("colour", "Red")]).await?;
cart.add(&shirt, 1).options([("size", "M"), ("colour", "Red")]).await?;   // the same line, now 3
cart.add(&mug, 1).await?;                                 // a line of its own

cart.set_quantity(line.id, 5).await?;                     // 0 removes it
cart.remove(line.id).await?;                              // Err(LineNotFound) when it's gone
cart.clear().await?;

if let Some(line) = cart.line(line.id) {
    println!("{} × {} at {}: {}", line.quantity, line.title, line.unit_price, line.total()?);
}
println!("{} items, {}", cart.count(), cart.subtotal()?);
# Ok(()) }
```

- Each change is saved when it's awaited, and `cart.lines` is then what's saved, oldest first.
- An add to a buyable the cart has with the same options adds to its line, at the fresh price;
  other options make another line. A line keeps its buyable's title, SKU, tags and weight, so a
  cart reads without the catalogue.
- A quantity is 1 to 1,000,000,000, and a cart has at most 250 lines; a line has at most 20
  options, each name and value up to 255 characters. Past them is `Invalid`, with a message for
  the customer, such as "Your cart is full: remove an item to add another."
- `count()` is the units, not the lines.

## Sell your own products

```rust,no_run
use laravel_cart::prelude::*;
use laravel_currency::Rounding;

pub struct Product {
    pub id: i64,
    pub name: String,
    pub price: String,                    // in US dollars
}

impl Buyable for Product {
    const KIND: &'static str = "products";

    fn buyable_id(&self) -> String {
        self.id.to_string()
    }

    async fn title(&self) -> laravel::Result<String> {
        Ok(self.name.clone())
    }

    async fn price(&self, currency: Currency) -> laravel::Result<Money> {
        // in the cart's currency, at laravel-currency's latest rate
        Ok(Money::of(&self.price, "USD")?.convert(currency, Rounding::Up).await?.money)
    }

    async fn find_buyable(id: &str) -> laravel::Result<Option<Self>> {
        Ok(None) // Product::find(id) in your catalogue
    }
}

# fn example(providers: &mut laravel::foundation::Providers) {
providers.add(CartServiceProvider::new().buyable::<Product>());   // so a cart can find it again
# }
```

- `KIND` is kept on the line as `buyable_type`, and `buyable_id` as `buyable_id`, up to 64
  characters each. `sku`, `tags` and `weight_grams` have defaults, for laravel-discount's and
  laravel-shipping-calculator's sake.
- `price` is asked for in the cart's currency. Keep a price in one currency and convert it, as
  above and as laravel-inventory's `Variant` does, or refuse the others with an error of your own;
  a price in another currency than the cart's is refused with `Money`.
- `Item`, the package's own, is for tests and examples; laravel-inventory's `Variant` is one with
  `inventory`, registered for you.

## Prices that change

```rust,no_run
# use laravel_cart::prelude::*;
# async fn example() -> laravel::Result<()> {
let mut cart = Cart::current().await?;
for change in cart.reprice().await? {                     // finds each buyable again, and saves
    println!("{} was {}, now {}", change.title, change.was, change.now);
}
# Ok(()) }
```

A line keeps the price it was added at, so the cart shows what the customer saw. `reprice()`
saves each line's price, title, SKU, tags and weight as the catalogue has them now, and says which
prices moved. Checkout does the same first, and refuses with `PricesChanged` when one moved, so
nobody pays a price they haven't seen. A buyable gone from the catalogue is `Unavailable`, and a
kind no provider registered is `UnknownBuyable`.

## Check out

```rust,no_run
# use laravel_cart::prelude::*;
# async fn place(checkout: &Checkout) -> laravel::Result<i64> { Ok(1) }
# async fn example() -> laravel::Result<()> {
let mut cart = Cart::current().await?;
let order = cart
    .checkout(async |checkout: Checkout| {
        // the cart, closed, with its lines, and what it costs, priced once more
        println!("cart {} for {}", checkout.cart.id, checkout.totals.total);
        place(&checkout).await                            // your order
    })
    .await?;
# Ok(()) }
```

- In one transaction, checkout closes the cart, prices it once more and calls your closure. An
  error from the closure rolls it all back, and the cart is open as it was. The closure is cloned
  to try again when the database asks to, so take the payment after it, not in it.
- It's refused with `Empty` for a cart with no lines, `PricesChanged` (the new prices saved),
  `Unavailable`, and `Closed` for a cart checked out already, such as on another server.
- The next `Cart::current()` is a new cart. A checked-out cart is kept for `CART_KEEP_DAYS`.
- `cart.totals()` is what checkout would charge: `subtotal`, `discount`, `shipping` and `total`.

## Hold stock

With the `inventory` feature, a line of a laravel-inventory `Variant` holds its stock.

```rust,no_run
# #[cfg(feature = "inventory")]
# mod example {
# use laravel_cart::prelude::*;
use laravel_inventory::{HoldsStock, InventoryError, Variant};

# async fn example(shirt: Variant) -> laravel::Result<()> {
let mut cart = Cart::current().await?;
match cart.add(&shirt, 2).await {                         // holds 2 of the shirt for the cart
    Ok(_) => {}
    Err(error) if error.is_not_enough_stock() => { /* say how many are left */ }
    Err(error) => return Err(error),
}
let held = cart.holds().count().await?;                   // laravel-inventory's holds, the cart's
# Ok(()) }
# }
```

- Each change holds the stock of its lines, a variant's total across them, and gives back what's
  no longer on a line. An add or a change past the stock left is refused with laravel-inventory's
  `NotEnoughStock`, and nothing changes. A merge on login lowers the quantities to the stock left,
  newest first, instead.
- A hold lasts laravel-inventory's `INVENTORY_HOLD_MINUTES`; each change holds again. Checkout
  holds once more, so it's refused when the stock is gone, and the order takes the holds:
  [Hand it all to the order](#hand-it-all-to-the-order).
- Deleting an old cart gives its holds back.
- Without laravel-inventory's provider, a cart of other buyables holds nothing, and a variant's
  line is refused with `Config` naming `InventoryServiceProvider`.

## Discount codes

With the `discount` feature, a cart takes laravel-discount's codes, and its automatic discounts.

```rust,no_run
# #[cfg(feature = "discount")]
# mod example {
# use laravel_cart::prelude::*;
use laravel_discount::DiscountError;

# async fn example() -> laravel::Result<()> {
let mut cart = Cart::current().await?;
match cart.apply_code("summer10").await {                 // saved once it applies, in capitals
    Ok(pricing) => {
        println!("{} off, {} to pay", pricing.discount, pricing.total);
        for code in pricing.displaced() { /* "SUMMER10 removed": it doesn't combine with this one */ }
    }
    Err(error) if error.is_code_not_found() => { /* say there's no such code */ }
    Err(error) => return Err(error),                      // Expired, UsedUp, DoesntCombine, ..
}
cart.remove_code("SUMMER10").await?;

let pricing = cart.pricing().await?;                      // the codes and the automatic discounts
for rejected in &pricing.rejected { /* a code that doesn't apply any more, and why */ }
# Ok(()) }
# }
```

- A code is saved only once laravel-discount says the cart can have it; a refused one saves
  nothing. The codes it doesn't combine with are taken off the cart, and named in
  `pricing.displaced()`. A cart has at most 10 codes.
- `pricing()` reads; it reserves nothing. A code that stops applying stays on the cart, in
  `pricing.rejected`, until checkout takes it off and refuses with its error, so the customer sees
  the price without it first.
- The order reserves the codes at checkout: [Hand it all to the order](#hand-it-all-to-the-order).
- Without laravel-discount's provider, `pricing`, `apply_code`, `totals` and `checkout` are
  refused with `Config` naming `DiscountServiceProvider`.

## Shipping

With the `shipping` feature, a cart has an address and a shipping option, quoted by
laravel-shipping-calculator.

```rust,no_run
# #[cfg(feature = "shipping")]
# mod example {
# use laravel_cart::prelude::*;
use laravel_shipping_calculator::Address;

# async fn example() -> laravel::Result<()> {
let mut cart = Cart::current().await?;
cart.ship_to(Address::new("GB").city("London").postcode("SW1A 1AA")).await?;
let address = cart.address();                             // Some(the address)

let quotes = cart.shipping_options().await?;              // cheapest first
for option in &quotes.options {
    println!("{} {}: {}", option.id, option.service, option.price);
}
if let Some(standard) = quotes.options.iter().find(|option| option.service == "Standard") {
    cart.choose_shipping(&standard.id).await?;            // Err(OptionGone) when it isn't offered
}
println!("{} to pay", cart.totals().await?.total);        // with the option's price
# Ok(()) }
# }
```

- The options are quoted for the lines, their weights, the address and the subtotal. A new
  address clears the chosen option. A change to the lines quotes again and keeps the chosen
  service, with its new id in `cart.shipping_option` and its new price in the totals, or clears
  it when that service isn't offered any more.
- `shipping_options()` without an address is `Invalid` ("Add a shipping address first."), and
  without a line too ("Add an item to your cart first.").
- With `discount`, a free shipping code ships free.
- Checkout quotes again, and is refused with `OptionGone` when the chosen option isn't offered now,
  with `AddressMissing` ("Add a shipping address.") for a line with a weight and no address, and
  with `ShippingNotChosen` for an address with no option chosen. A cart with no weight checks out
  with no address.

## Hand it all to the order

At checkout, the order takes what the cart has: the holds, the codes and the option.

```rust,no_run
# #[cfg(all(feature = "inventory", feature = "discount", feature = "shipping"))]
# mod example {
# use laravel_cart::prelude::*;
use laravel::model::model;
use laravel_discount::RedeemsDiscounts;
use laravel_inventory::HoldsStock;
use laravel_shipping_calculator::Shipping;

#[model]
pub struct Order {
    pub id: i64,
}

impl HoldsStock for Order {}          // it takes the cart's holds
impl RedeemsDiscounts for Order {}    // and reserves its codes

# async fn place(checkout: &Checkout) -> laravel::Result<Order> { unimplemented!() }
# async fn example() -> laravel::Result<()> {
let mut cart = Cart::current().await?;
let order = cart
    .checkout(async |checkout: Checkout| {
        let order = place(&checkout).await?;              // with checkout.cart.lines and checkout.totals
        checkout.cart.transfer_holds_to(&order).await?;
        order.reserve_discounts(&checkout.pricing).await?;
        if let (Some(shipment), Some(option)) = (&checkout.shipment, &checkout.shipping) {
            Shipping::confirm(shipment, option).await?;
        }
        Ok(order)
    })
    .await?;
# Ok(()) }
# }
```

It's all in checkout's transaction: an error rolls the order, the holds and the codes back with the
cart. Then commit the holds and the codes when the order is paid, as laravel-inventory's and
laravel-discount's READMEs say.

## When a call is refused

```rust,no_run
# use laravel_cart::prelude::*;
# async fn example(line: i64) -> laravel::Result<()> {
let mut cart = Cart::current().await?;
match cart.set_quantity(line, 3).await {
    Ok(()) => {}
    Err(error) if error.is_line_not_found() => { /* it was removed in another tab */ }
    Err(error) if error.is_closed() => { /* checked out meanwhile: refresh the page */ }
    Err(error) => return Err(error),
}
# Ok(()) }
```

- A refusal is a `laravel::Error` carrying the package's `Error`. The `CartError` checks are in
  the prelude: `is_no_current_cart`, `is_line_not_found`, `is_closed`, `is_empty`,
  `is_prices_changed`, `is_line_unavailable`, `is_unknown_buyable`, `is_invalid_input`,
  `is_misconfigured`, `is_money_refused` and, with `shipping`, `is_address_missing` and
  `is_shipping_not_chosen`. `Error::from_laravel(&error)` gives the `Error`, for its fields.
- Returned from a handler, a refusal answers 404 (a line not found), 409 (the cart as it is) or
  422 (an argument), and a JSON request gets `{"message", "error", ..}`: a plain `message` for the
  customer, the `error` code, and the fields, such as `PricesChanged`'s `changes`. The message for
  the developer, which says what to do, is logged at `debug`.
- A 500 (a provider or a setting to fix) is left to the framework, as any server error is.

```json
{"message": "That item isn't in your cart any more.", "error": "line_not_found", "line": 7}
```

The [reference](docs/api.md#errors) has every error, and what to do about it.

## Old carts

```text
$ laravel cart:prune
Deleted 8 carts.
```

`cart:prune` runs hourly on its own: it deletes the open carts nobody changed for
`CART_KEEP_DAYS` days (30 by default), and the checked-out ones that long after checkout, with
their lines, and with `inventory` gives their holds back. A cart changed while it runs is kept.

## Test your app

```rust,no_run
# use laravel_cart::prelude::*;
# async fn example() -> laravel::Result<()> {
let shirt = Item::new("SHIRT", "Shirt", Money::of("19.00", "USD")?).tags(["summer"]).weight_grams(200);
let mut cart = Cart::for_user(42).await?;
cart.add(&shirt, 2).await?;
cart.assert_has(&shirt, 2).assert_count(2).assert_subtotal(Money::of("38.00", "USD")?);

Item::set_price("SHIRT", Money::of("21.00", "USD")?);    // the catalogue's price moves
let refused = cart.checkout(async |checkout: Checkout| Ok(checkout.cart.id)).await;
assert!(refused.unwrap_err().is_prices_changed());

Item::remove("SHIRT");                                   // gone: the next reprice is Unavailable
cart.clear().await?;
cart.assert_missing(&shirt).assert_empty();
# Ok(()) }
```

- `Item` is a buyable kept in memory, found again by its id without a provider. Items are shared
  by every test in the process, so give each test ids of its own.
- The assertions read the cart as it is in memory, after the change that saved it, and panic with
  what they found.
- Give the checkout closure's argument its type, `async |checkout: Checkout|`, so Rust can infer
  the closure.
- With `organization`, the framework's `assert_database_*` on `carts` and `cart_lines` read
  outside any shop, which laravel-organization refuses: wrap them, as in
  `laravel_organization::without_organization_scope(async { app.assert_database_count("carts", 2).await }).await`.

## Organizations

With the `organization` feature, each laravel-organization organization, a shop, has carts of its
own: a customer has a cart at each shop, and a cart or line id from another shop reaches nothing.

```rust,no_run
# #[cfg(feature = "organization")]
# mod example {
# use laravel_cart::prelude::*;
use laravel_organization::{BelongsToTenant, Organization};

// A storefront's handler, once it has found its shop from the host or the path
pub async fn show(shop: &Organization) -> laravel::Result<String> {
    shop.make_current();
    let cart = Cart::current().await?;                    // the visitor's cart at this shop
    Ok(format!("{} items", cart.count()))
}

# async fn example(shop: Organization) -> laravel::Result<()> {
// In a job or a command, name the shop
let cart = shop.execute(|| Cart::for_user(42)).await?;
// The shop's own reads go through laravel-organization's scope
let open = Cart::scoped().filter(Cart::checked_out_at.is_null()).count().await?;
# Ok(()) }
# }
```

- A guest has no organization current (laravel-organization's `IdentifyOrganization` is for
  members), so a storefront makes its shop current, from the host or the path, before it reads
  the cart. Each shop's guest then has their own cart, with one token.
- A cart belongs to the organization current when it was made; outside any it's 0, as without
  the feature, so turning it on needs no migration.
- The package's calls find the current organization's carts alone. laravel-organization refuses
  an app's own read without its scope: read carts with `Cart::scoped()` and lines with
  `CartLine::scoped()`, or through their cart.
- `cart:prune` deletes every organization's old carts.

## What the package decided

These are the defaults the package chose, as the owner answered them.

- **A merge keeps the larger quantity** of a line both carts have, and the newer price, not the
  sum.
- **A line keeps its price until `reprice()`**, and checkout reprices, saves and refuses with
  `PricesChanged`, so nobody pays a price they didn't see.
- **Stock that runs out refuses the add or the change**, and nothing changes; a merge lowers the
  quantity to what's left; checkout refuses.
- **A code that stops applying is taken off at checkout**, which refuses with its error.
- **No named carts (wishlists) and no events** in this version.
- **A storefront makes its shop current** before it reads the cart, so each shop's guest has their
  own cart; the cart takes no shop id itself.
- **A cart is kept 30 days** after its last change (`CART_KEEP_DAYS`, 1 to 365), and a
  checked-out one that long after checkout. A setting out of range fails at boot.
- **A cart has one currency**: the visitor's when it's made, and a merge into an empty user cart
  takes the guest's.
- **Refusals answer 404, 409 or 422**, with a plain `message` for a JSON client, and a setting to
  fix 500; see [Errors](docs/api.md#errors).

## Limits

- **No tax, and no order.** Totals are the lines, less the discount, plus shipping; an order is
  yours or laravel-orders'.
- **The package doesn't authorize.** `Cart::current()` is the visitor's own, but `Cart::for_user`
  is anyone's: call it with the logged-in user's id, or an admin's choice you've checked, never an
  id from a request. Rate-limit adds as you would any write.
- **A merge on login can fail on stock another cart takes at the same moment**: it lowers the
  lines to the stock left, then holds, and a hold taken between the two fails the merge. It's
  logged, the guest cart kept, and tried again on the next request.
- **The sibling packages' checks share names.** laravel-inventory's, laravel-discount's and
  laravel-shipping-calculator's error traits each have `is_invalid`, `is_config` and `is_money`
  (and laravel-inventory's and laravel-discount's `is_not_in_organization`), so with two of them
  in scope, `error.is_invalid()` doesn't compile: call `DiscountError::is_invalid(&error)`. The
  cart's own checks have names of their own, so they work with any of them.
- A `Cart` is a snapshot: another server's change shows in it after the next change of yours, or
  the next `Cart::current()`.
- No API tokens: a guest's cart is in their session, so an API client logs in, or the app finds a
  cart with `Cart::for_user`.

## Many servers at once

```rust,no_run
# use laravel_cart::prelude::*;
# async fn example(mut one: Cart, mut two: Cart) -> laravel::Result<()> {
// One cart, checked out on two servers at once: one does, the other gets Err(Closed)
let (first, second) = tokio::join!(
    one.checkout(async |checkout: Checkout| Ok(checkout.totals.total)),
    two.checkout(async |checkout: Checkout| Ok(checkout.totals.total)),
);
# Ok(()) }
```

- Each change locks the cart's row first, with a conditional `UPDATE`, then writes its lines and
  reads the cart again, in one transaction tried again on a deadlock. So adds to one cart on many
  servers take turns, and each lands.
- Checkout closes the cart with `UPDATE .. WHERE checked_out_at IS NULL`: of servers checking one
  cart out at once, one does, and the others are `Closed`.
- A merge locks the guest's cart too, so two requests seeing one login merge once.
- Two servers saving a visitor's first cart save one, as its open key is unique.
- `cart:prune` deletes each cart where its `updated_at` is still what it read, so every server
  can run it at once, and a cart changed meanwhile is kept.
- `tests/distributed.rs` runs three servers on one database, on SQLite, PostgreSQL and MySQL: 24
  adds to one cart, six guests logging in on two servers each, six carts each checked out from all
  three, and two prunes, at once. Afterwards every add is in the cart, each login sees its guest's
  cart merged, each cart was checked out once, and each old cart was deleted once.

## Testing the crate

`cargo test --all-features --features laravel/database-sqlite` runs everything on SQLite.
[docs/api.md](docs/api.md#testing-the-crate) says how to run it on PostgreSQL and MySQL, as CI
does.

## License

MIT.
