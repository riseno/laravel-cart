# laravel-cart

Shopping carts for [Laravel Rust](https://github.com/laravel/rust-framework): a cart per customer
and shop, with lines that keep their price, title and options, changed safely from many servers at
once.

## At a glance

```toml
laravel-cart = "0.1"   # features: inventory, discount, shipping, organization
```

```rust,no_run
# use laravel_cart::prelude::*;
# async fn example(providers: &mut laravel::foundation::Providers) -> laravel::Result<()> {
providers.add(CartServiceProvider::new());                // src/app.rs; then `laravel migrate`
// .env: CURRENCY_DEFAULT=USD  CART_KEEP_DAYS=30

let shirt = Item::new("SHIRT", "Shirt", Money::of("19.00", "USD")?);   // or any Buyable
let mut cart = Cart::for_user(42).await?;                 // saved by its first line
let line = cart.add(&shirt, 2).options([("size", "M")]).await?;   // same options: one line
cart.set_quantity(line.id, 3).await?;                     // 0 removes it
cart.remove(line.id).await?;
cart.clear().await?;

for line in cart.lines.iter() {                           // oldest first
    println!("{} × {} at {}", line.quantity, line.title, line.unit_price);
}
println!("{} items, {}", cart.count(), cart.subtotal()?);
# Ok(()) }
```

A refused call is a `laravel::Error` carrying [`Error`](src/error.rs): `error.is_closed()`,
`error.is_line_not_found()`, and a JSON body with a message for the customer.
