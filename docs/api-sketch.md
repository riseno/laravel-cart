# API sketch

**This is the design from before the code, not the API as shipped.** The README and `docs/api.md`
describe what shipped, and they win wherever they differ. The sketch shows the public API on one
screen, the concepts it has and the ones it leaves out, and why.

## The whole package in one screen

```rust,ignore
use laravel_cart::prelude::*;

// Setup: src/app.rs and .env
providers.add(CurrencyServiceProvider::new());
providers.add(CartServiceProvider::new().user::<User>().buyable::<Product>());   // guests and users
// CART_KEEP_DAYS=30

// The visitor's cart: a guest's by the session, a user's once logged in; a guest's merges in once
Cart::current().await?.add(&variant, 2).await?;                  // laravel-inventory's Variant, or any Buyable
let mut cart = Cart::current().await?;
cart.add(&shirt, 1).options([("size", "M")]).await?;             // same buyable and options: one line
cart.set_quantity(line_id, 3).await?;  cart.remove(line_id).await?;  cart.clear().await?;
cart.lines;  cart.subtotal()?;  cart.count();  cart.is_empty();  // CartLine { buyable_id, title, quantity, unit_price, options, .. }
let cart = Cart::for_user(42).await?;                            // in a job or a command

// Discount codes (feature `discount`)
cart.apply_code("SUMMER10").await?;                              // Err(CodeNotFound), Err(Expired), ..
cart.remove_code("SUMMER10").await?;
let pricing = cart.pricing().await?;                             // laravel-discount's Pricing

// Shipping (feature `shipping`)
cart.ship_to(Address::new("GB").postcode("SW1A 1AA")).await?;
let quotes = cart.shipping_options().await?;                     // laravel-shipping-calculator's Quotes
cart.choose_shipping(&quotes.options[0].id).await?;

// Totals, prices, checkout
let totals = cart.totals().await?;                               // Totals { subtotal, discount, shipping, total }
let changes = cart.reprice().await?;                             // Vec<PriceChange>: the catalogue's prices now
let order = cart.checkout(async |checkout| Order::place(checkout).await).await?;   // once: Err(Closed) after

// Tests
let shirt = Item::new("SHIRT", "Shirt", usd("19.00"));          // a Buyable with a price you set
cart.assert_has(&shirt, 2);  cart.assert_count(3);  cart.assert_subtotal(usd("57.00"));
```

## Concepts, and only these

| Concept | What it is |
| --- | --- |
| `Cart` | A model: one customer's open lines in one currency, with codes, an address and a shipping choice |
| `CartLine` | A model: one buyable with its options, a quantity, and the unit price it was added at |
| `Buyable` | A trait: anything a cart can hold; laravel-inventory's `Variant` with `inventory`, `testing::Item`, and yours |
| `Totals` | What the cart costs: subtotal, discount, shipping and total, all `Money` |
| `PriceChange` | A line whose catalogue price isn't the one it was added at |
| `Checkout` | What laravel-orders gets: the closed cart, its totals, its pricing and its shipping choice |
| `CartConfig` | The settings, from `CART_*` variables |

Left out of pass 1: tax, named carts (a wishlist), saved-for-later, gift cards, and a cart token
for API clients. Where they would go:

- **Tax**: a `Totals.tax: Money`, and an `integrations/tax.rs` that prices the cart after
  discounts and before shipping (or after, as the tax package says), behind its own feature.
  `cart.totals()` is the one place that adds it.
- **Named carts**: a `name` column, `""` for the cart, in the open key (`user:42:wishlist`), and
  `Cart::named("wishlist")`. The tables and the unique index take it without a new table; only
  `open_key`'s value and one finder change. Not cheap enough for pass 1 because merge, prune and
  checkout would each need a rule for it.
- **API clients**: an `X-Cart-Token` header the middleware reads as it reads the session, so a
  mobile app gets the same `Cart::current()`.

## Names, and why

- **`Cart::current()`**: the owner's line, as `Auth::user()`. The visitor is the request's: the
  logged-in user, else the guest the session names. Outside a request it's `Err(NoCurrentCart)`,
  which names `Cart::for_user(id)`.
- **`cart.add(&buyable, quantity)`**, **`.set_quantity(line, quantity)`**, **`.remove(line)`**,
  **`.clear()`**: the words of the Laravel cart packages, but `set_quantity` for their `update`,
  which `#[model]` already names (the model's own update). `add` of a line the cart has adds to
  its quantity; `set_quantity` sets it, and `0` removes the line. Lines are named by their `id`,
  which is what a form posts back.
- **`.options([("size", "M")])`**: the attributes a customer chose that make a line its own, as
  an engraving does. Same buyable and options is one line; other options are another.
- **`Buyable`**, as Cashier's `Billable`: a buyable says its kind, id, title and price in a
  currency; the cart keeps a copy on the line, so a cart reads without the catalogue.
- **`cart.reprice()`**, **`cart.checkout(..)`**: a cart learns a price changed only when it asks
  (owner's decision 2): `reprice()` asks every line's buyable and saves the new prices, and
  checkout runs it first. A cart page that wants to show "the price changed" calls it.
- **`cart.checkout(async |checkout| ..)`**, not a `Checkout` the caller must remember to
  finish: the closure runs inside the transaction that closes the cart, so the order is written
  and the cart closed together, or neither.
- **`apply_code`, `ship_to`, `choose_shipping`**: each sibling's own words, on the cart, saved.
  `pricing()` and `shipping_options()` return the sibling's own types, so there's nothing new to
  learn.

## Every public item

`✓` is in the foundation already; the rest is each later step's to build, with this signature.

### Setup

```rust,ignore
CartServiceProvider::new() -> Self               // ✓ migrations, error rendering, boot check; step 2 cart:prune
    .buyable::<B: Buyable>() -> Self             // ✓ a kind reprice and merge can find again
    .user::<U: Authenticatable>() -> Self        // step 2: the users whose carts follow their login
```

- The provider adds a `web` middleware (step 2) that gives a guest a token in the session, the
  first time a change needs one, and reads the logged-in user through `Auth<U>`. Without
  `.user::<U>()` every visitor is a guest.
- laravel-currency's provider is needed for its middleware: a new cart's currency is the
  visitor's (`VisitorCurrency`). Outside a request it's `CURRENCY_DEFAULT`.
- With `inventory`, `Variant` is a buyable already; `.buyable::<Variant>()` isn't needed.

### Settings (`CartConfig`, ✓)

| Variable | Default | What it sets |
| --- | --- | --- |
| `CART_KEEP_DAYS` | `30` | How many days a cart nobody changes is kept: 1 to 365 |

```rust,ignore
Application::configure().with_config(|config, _env| {     // src/app.rs
    config.section_mut::<CartConfig>().keep_days = 7;
})
```

- Boot refuses a setting out of range, naming the variable and the range.
- Hold times are laravel-inventory's (`INVENTORY_HOLD_MINUTES`), not the cart's.

### Carts (✓ the model and `for_user`, step 2 `current` and merging)

```rust,ignore
Cart::current() -> Cart                          // step 2; Err(NoCurrentCart) outside a request
Cart::for_user(id: impl Display) -> Cart         // ✓ the user's open cart, or a new one, unsaved

#[non_exhaustive] pub struct Cart {              // ✓ #[model(table = "carts")]
    pub id: i64,                                 // 0 until its first line is added
    pub organization_id: i64,                    // 0 without `organization`
    pub user_id: Option<String>,                 // None for a guest's
    pub currency: Currency,
    pub codes: Json<Vec<String>>,                // with `discount`: the codes entered
    pub shipping_option: Option<String>,         // with `shipping`: the chosen option's id
    pub checked_out_at: Option<Timestamp>,
    pub created_at: Timestamp,  pub updated_at: Timestamp,
    pub lines: HasMany<CartLine>,                // loaded by every call here, oldest first
}
cart.line(id) -> Option<&CartLine>               // ✓
cart.subtotal() -> Result<Money>                 // ✓ zero in its currency when empty; Err(Money) on overflow
cart.count() -> i64                              // ✓ the units, not the lines
cart.is_empty() -> bool                          // ✓
```

- **Finding a cart** (✓): the open cart of the visitor in the current organization, with its
  lines, or a new cart that isn't saved, so a visit that adds nothing writes nothing. The first
  change saves it. One open cart per visitor: a unique index on `(organization_id, open_key)`,
  where `open_key` is `user:{id}` or `guest:{sha256 of the token}`, and `NULL` once the cart is
  closed. Two servers making the same visitor's first cart make one.
- **Safe ids**: every query is by the visitor's key or by the cart's id *and* organization, so a
  token or a line id from a request reaches only that visitor's cart in that shop. The token is a
  40-character random string kept in the session; the table keeps only its hash.
- **Merging on login** (step 2, owner's decision 1): the first `Cart::current()` of a logged-in
  user whose session still names a guest cart moves the guest's lines into the user's, in one
  transaction that deletes the guest cart. Two servers merging at once: one deletes it, the
  other finds nothing, so it happens once. A line both carts have keeps the larger quantity and
  the newer price. A user cart with lines keeps its currency, and lines in another are priced in
  it again; an empty one takes the guest's. With `inventory`, holds move to the user's cart, and
  a quantity there's no stock for is lowered to what there is. A merge that fails is logged at
  `warn` and tried again on the next request; the guest's cart is kept meanwhile.
- **Organizations**: the current organization's carts only; a storefront makes its shop current
  (`shop.make_current()`) before the cart's middleware, so each shop's guest has its own cart.

### Lines (✓)

```rust,ignore
cart.add(&impl Buyable, quantity: i64) -> PendingAdd   // awaited: the line, Result<CartLine>
    .options(impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>) -> PendingAdd
cart.set_quantity(line: i64, quantity: i64) -> () // 0 removes it; Err(LineNotFound)
cart.remove(line: i64) -> ()                     // Err(LineNotFound)
cart.clear() -> ()

#[non_exhaustive] pub struct CartLine {          // ✓ #[model(table = "cart_lines")]
    pub id: i64,  pub cart_id: i64,  pub organization_id: i64,
    pub buyable_type: String,                    // Buyable::KIND, such as "inventory_variants"
    pub buyable_id: String,
    pub sku: String,  pub title: String,
    pub options: Json<BTreeMap<String, String>>,
    pub tags: Json<Vec<String>>,                 // the buyable's, for laravel-discount's conditions
    pub quantity: i64,
    pub unit_price: Money,                       // the buyable's price when it was added or repriced
    pub weight_grams: Option<i64>,               // the buyable's, for laravel-shipping-calculator
    pub created_at: Timestamp,  pub updated_at: Timestamp,
}
line.total() -> Result<Money>                    // unit price × quantity

pub trait Buyable: Send + Sync {                 // ✓
    const KIND: &'static str;                    // what kind it is, stored on the line
    fn buyable_id(&self) -> String;
    fn title(&self) -> String;
    fn sku(&self) -> String { self.buyable_id() }
    fn price(&self, currency: Currency) -> impl Future<Output = laravel::Result<Money>> + Send;
    fn find_buyable(id: &str) -> impl Future<Output = laravel::Result<Option<Self>>> + Send;
    fn tags(&self) -> Vec<String> { vec![] }
    fn weight_grams(&self) -> Option<i64> { None }
}
```

- **Concurrent changes**: each change is one transaction whose first statement is an update of
  the cart row (its `updated_at`), which locks it on PostgreSQL and MySQL and takes SQLite's
  write lock, so two tabs or servers changing one cart take turns, and a deadlock is retried.
  Adding to a line is `quantity = quantity + n` in the database, so two adds of 1 make 2, never
  1 or 3. A closed cart's update changes no row: `Err(Closed)`.
- **Checked first** (`Err(Invalid)`): a quantity of 1 to 1,000,000,000 (0 too for `set_quantity`),
  20 options at most, each name and value up to 255 characters, and 250 lines a cart. A line's
  total that doesn't fit is `Err(Money)`.
- **The price** is the buyable's in the cart's currency when it's added; adding to a line takes
  the fresh price, title and SKU. A price in another currency is `Err(Money(CurrencyMismatch))`.
- After each change the cart's lines are loaded again, so `cart.lines` is what's saved.

### Stock (step 3, feature `inventory`)

- `impl Buyable for Variant` (✓): its kind is `inventory_variants`, its price
  `variant.price.in_currency(currency, Rounding::Up)`, its title the variant's, its SKU the
  variant's or its id.
- `impl HoldsStock for Cart`: a cart holds what its lines have. In the same transaction as the
  change, `add` and `set_quantity` hold the variant's total across its lines, `remove` releases it,
  `clear` releases them all. Not enough stock is laravel-inventory's `Err(NotEnoughStock)`
  ("Only 2 left."): the change is rolled back, and the line stays as it was. A variant that
  isn't for sale is `Err(NotForSale)`.
- A hold lasts `INVENTORY_HOLD_MINUTES` and `inventory:sweep` expires it; the line stays. Every
  change to the cart holds its variants again, and checkout holds every line again first, so a
  checkout never sells stock it doesn't have.
- laravel-orders moves the holds with `checkout.cart.transfer_holds_to(&order)` in its closure.

### Discounts (✓ pricing, step 3 the codes, feature `discount`)

```rust,ignore
impl From<&Cart> for Basket                      // ✓ its lines by SKU with tags, its codes and user
cart.pricing() -> Pricing                        // ✓ Discount::price(&cart)
cart.apply_code(code) -> Pricing                 // step 3: Discount::apply(code, &cart), then saved; its errors
cart.remove_code(code) -> ()                     // step 3: case doesn't matter
```

- Pricing is read-only: a code isn't reserved until laravel-orders reserves it. A code saved on
  a cart that stops applying (expired, used up) is in `pricing.rejected`; at checkout it's taken
  off and the checkout refused with its error, so the customer sees why (owner's decision 4).

### Shipping (step 4, feature `shipping`)

```rust,ignore
cart.ship_to(Address) -> ()                      // saved; the chosen option is cleared
cart.address() -> Option<Address>                // where ship_to(..) saved it
cart.shipment() -> Option<Shipment>              // its lines, weights, subtotal and free shipping
cart.shipping_options() -> Quotes                // Shipping::quote(&cart.shipment()); Err(Invalid) with no address
cart.choose_shipping(id: &str) -> ShippingOption // found in a fresh quote; Err(OptionGone)
```

- `shipment.free_shipping` is laravel-discount's `pricing.free_shipping` with both features.
- An option id is a hash of where and what is shipped, so a line change makes the chosen id
  stale; `totals()` then has no shipping and checkout refuses with `Err(OptionGone)`: choose
  again.

### Totals, prices and checkout (✓ the types, step 4 the calls)

```rust,ignore
cart.totals() -> Totals                          // step 4
#[non_exhaustive] pub struct Totals {            // ✓ Serialize
    pub subtotal: Money,  pub discount: Money,   // discount is zero without `discount`
    pub shipping: Option<Money>,                 // None with no option chosen, or without `shipping`
    pub total: Money,                            // subtotal - discount + shipping
}

cart.reprice() -> Vec<PriceChange>               // step 4: saves the new prices, titles and SKUs
#[non_exhaustive] pub struct PriceChange {       // ✓ Serialize
    pub line: i64,  pub title: String,  pub was: Money,  pub now: Money,
}

cart.checkout(f: impl AsyncFnOnce(Checkout) -> laravel::Result<T> + Clone) -> T   // step 4
#[non_exhaustive] pub struct Checkout {          // ✓
    pub cart: Cart,                              // closed, with its lines
    pub totals: Totals,
    pub pricing: Pricing,                        // with `discount`: what laravel-orders reserves
    pub shipment: Option<Shipment>,              // with `shipping`: what laravel-orders confirms
    pub shipping: Option<ShippingOption>,        //   with Shipping::confirm(&shipment, &option)
}
```

- **Checkout, in order**: an empty cart is `Err(Empty)`; `reprice()`, and any change is
  `Err(PricesChanged { changes })` with the new prices saved, so the customer sees them and
  checks out again; a code that stopped applying is taken off and refused. Then, in one
  transaction (retried on a deadlock, so the closure is `Clone`): lock the cart, close it
  (`checked_out_at`, and its open key cleared, so the next `Cart::current()` is a new cart),
  hold every line again, work out the totals, find the chosen option in a fresh quote, and call
  the closure. An error from the closure rolls everything back, and the cart is open as it was.
- **Once**: closing is a conditional update on an open cart. A second checkout, on any server,
  changes nothing and is `Err(Closed)`.

### Pruning (step 2)

`cart:prune`, scheduled hourly on every server: deletes the open carts nobody changed for
`CART_KEEP_DAYS` days, and the closed ones that long after checkout, oldest first in batches.
Each delete is conditional on `updated_at`, so two servers pruning at once delete each cart
once, and a cart changed meanwhile is kept. With `inventory`, a cart's holds are released before
it's deleted. Holds expire on their own schedule, `inventory:sweep`.

### Errors (✓)

`laravel_cart::Error`, each saying what to do next, with a `message()` a customer can read:

| Variant | Status | Customer message |
| --- | --- | --- |
| `NoCurrentCart` | 500 | Your cart can't be found right now. |
| `LineNotFound { line }` | 404 | That item isn't in your cart any more. |
| `Closed` | 409 | This cart has already been checked out or has expired. Please refresh the page. |
| `Empty` | 422 | Your cart is empty. |
| `PricesChanged { changes }` | 409 | Some prices in your cart have changed. Please check them and try again. |
| `Unavailable { line, title }` | 409 | Shirt is no longer available. |
| `UnknownBuyable { kind }` | 500 | Your cart can't be checked right now. |
| `Invalid { reason, message }` | 422 | the reason, such as "A quantity can't be over 1,000,000,000." |
| `Config`, `Money` | 500, 422 | as laravel-discount's |

`error.is_closed()` and the like test a `laravel::Error`, through the `CartError` trait. A JSON
request gets `{"message", "error", ..fields}`, and the developer's message is logged at `debug`.
The siblings' errors (`NotEnoughStock`, `CodeNotFound`, `OptionGone`, ..) pass through as theirs.
The developer's messages name the fix: "call Cart::for_user(id) outside a request", "register
it with CartServiceProvider::new().buyable::<Product>()".

### Events (none in pass 1)

A cart changes on every click, so events for its changes would be noise at volume, and
abandoned-cart mail reads `updated_at`. What matters happens elsewhere already: laravel-inventory
publishes `StockHeld` and `StockReleased`, and laravel-orders will publish the order.

### Organizations (✓, feature `organization`)

Carts and lines have an `organization_id`, 0 without the feature, set from
`Organization::current()` when they're made; they're laravel-organization's
`#[belongs_to_organization]` models with its hooks, as laravel-shipping-calculator's are. Every
query of the package's compares `organization_id`, so its guard passes them; an app's own read
uses `Cart::scoped()`. A cart's open key is unique per organization.

### Testing (✓ `Item`, step 2 the assertions)

```rust,ignore
Item::new(id, title, price: Money) -> Item       // ✓ a Buyable kept in memory: one id per test
    .tags([..]) .weight_grams(n)
Item::set_price(id, Money)                       // ✓ the next reprice sees it
Item::remove(id)                                 // ✓ the next reprice finds nothing: Err(Unavailable)
cart.assert_has(&impl Buyable, quantity)  .assert_missing(&impl Buyable)
cart.assert_count(units)  .assert_subtotal(Money)  .assert_empty()
```

## Owner's decisions

Answered 2026-12-15: (a) for all six.

1. **Merging on login**: a line both carts have keeps the larger quantity, not the sum, so a
   customer who added a shirt on their phone and their laptop has one shirt, not two.
2. **A price that changed**: the line keeps the price it was added at until `reprice()`, and
   checkout reprices, saves, and refuses with `Err(PricesChanged)`, so nobody pays a price they
   didn't see.
3. **Stock that runs out**: the add or update is refused with `NotEnoughStock` and nothing
   changes; a merge lowers the quantity to what's left; checkout refuses.
4. **A code that stops applying**: checkout takes it off and refuses with its error.
5. **Named carts and events**: neither in pass 1.
6. **Organizations**: the storefront makes its shop current, in its own middleware or in the
   handler before `Cart::current()`, so each shop's guest has its own cart.
