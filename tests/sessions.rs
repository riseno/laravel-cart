//! A visitor's cart over requests: a guest's, kept by a token in the session, merged into their
//! user's on login, and every old cart pruned by `cart:prune`; and the tests' assertions.

mod common;

use std::cell::{Cell, RefCell};
use std::panic;
use std::sync::Once;

use common::web::{TOKEN, User, add, cart_of, deleted, show, token_of, user};
use common::{Cluster, cluster_of, error, usd};
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::model::update;
use laravel::routing::Router;
use laravel::testing::prelude::*;
use laravel::time::{Dates, ToSpan};
use laravel_cart::prelude::*;
use serde_json::json;
use sha2::{Digest, Sha256};
#[cfg(any(feature = "inventory", feature = "organization"))]
use {common::web::reply, laravel::routing::Params};

/// `n` servers with sessions, users, laravel-currency and the cart, and the routes below.
async fn shop(n: usize) -> Cluster {
    cluster_of(n, app).await
}

fn app(app: ApplicationBuilder) -> ApplicationBuilder {
    app.with_auth(|auth, _| {
        auth.session::<laravel::model::Users<User>>();
    })
    .with_providers(|providers| {
        providers.add(laravel_currency::CurrencyServiceProvider::new());
        #[cfg(feature = "inventory")]
        providers.add(laravel_inventory::InventoryServiceProvider::new());
        providers.add(CartServiceProvider::new().user::<User>());
    })
    .with_routing(|routing, _| {
        routing.web(routes);
    })
}

fn routes(route: &mut Router) {
    route.get("/cart", show);
    route.post("/cart/{item}/{quantity}", add);
    route.get("/merged", merged);
    #[cfg(feature = "inventory")]
    route.post("/hold/{variant}/{quantity}", hold);
    #[cfg(feature = "organization")]
    route.post("/shops/{shop}/{item}", at_shop);
}

/// `GET /merged`: what the request's merge changed, as the lines lowered and the lines dropped,
/// or `none` for a request that merged nothing.
async fn merged() -> laravel::Result<String> {
    let Some(merge) = Cart::current().await?.merged().await else {
        return Ok("none".into());
    };
    let lowered: Vec<_> = (merge.lowered.iter())
        .map(|line| (&line.title[..], line.from, line.to))
        .collect();
    let dropped: Vec<_> = merge.dropped.iter().map(|line| &line.title[..]).collect();
    Ok(format!("lowered {lowered:?} dropped {dropped:?}"))
}

async fn carts(shop: &Cluster) -> u64 {
    shop.on(0, async || Cart::query().count().await.unwrap())
        .await
}

#[tokio::test]
async fn a_guest_keeps_their_cart_by_a_token_whose_hash_alone_is_stored() {
    let shop = shop(1).await;
    let app = &shop.apps[0];
    let _shirt = Item::new("guest-shirt", "Shirt", usd("19.00"));

    let look = app.get("/cart").await;
    assert_eq!(look.text(), "0 0 USD");
    look.assert_session_missing(TOKEN);
    assert_eq!(carts(&shop).await, 0, "a look writes nothing");

    let first = app.post("/cart/guest-shirt/2").await;
    let token = token_of(&first);
    assert_eq!(token.len(), 40);
    let keys = shop
        .on(0, async || {
            db::table("carts")
                .pluck::<Option<String>>("open_key")
                .await
                .unwrap()
        })
        .await;
    let hash: String = Sha256::digest(&token)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(keys, [Some(format!("guest:{hash}"))]);

    let id = cart_of(&first.text());
    let again = app
        .post("/cart/guest-shirt/1")
        .with_cookies_from(&first)
        .await;
    assert_eq!(again.text(), format!("{id} 3 USD"));
    again.assert_session_has(TOKEN, &token);

    let other = app.post("/cart/guest-shirt/1").await;
    assert_ne!(cart_of(&other.text()), id, "another guest, another cart");
    let forged = app
        .get("/cart")
        .with_session(json!({ TOKEN: "x".repeat(40) }))
        .await;
    assert_eq!(forged.text(), "0 0 USD");
}

#[tokio::test]
async fn a_new_cart_takes_the_visitors_currency() {
    let shop = shop(1).await;
    let _scarf = Item::new("currency-scarf", "Scarf", Money::of("5.00", "EUR").unwrap());
    let added = shop.apps[0]
        .post("/cart/currency-scarf/1?currency=EUR")
        .await;
    assert!(added.text().ends_with(" 1 EUR"), "{}", added.text());
}

#[tokio::test]
async fn login_merges_the_guests_cart_into_the_users() {
    let shop = shop(1).await;
    let app = &shop.apps[0];
    let shirt = Item::new("merge-shirt", "Shirt", usd("19.00"));
    let mug = Item::new("merge-mug", "Mug", usd("8.50"));
    let cap = Item::new("merge-cap", "Cap", usd("12.00"));

    let guest = app.post("/cart/merge-mug/1").await;
    // A minute apart, so the newer line is newer on a database that keeps whole seconds.
    app.travel(1.minutes());
    let mine = app.post("/cart/merge-shirt/1").acting_as(&user(1)).await;
    Item::set_price("merge-mug", usd("9.00"));
    app.post("/cart/merge-mug/3").acting_as(&user(1)).await;
    app.travel(1.minutes());
    Item::set_price("merge-shirt", usd("21.00"));
    app.post("/cart/merge-shirt/2")
        .with_cookies_from(&guest)
        .await;
    let guest = app
        .post("/cart/merge-cap/1")
        .with_cookies_from(&guest)
        .await;

    let login = app
        .get("/cart")
        .with_cookies_from(&guest)
        .acting_as(&user(1))
        .await;
    let id = cart_of(&mine.text());
    assert_eq!(login.text(), format!("{id} 6 USD"));
    login.assert_session_missing(TOKEN);
    assert_eq!(carts(&shop).await, 1, "the guest's cart is deleted");
    shop.on(0, async || {
        // The larger quantity at the newer line's price: the user's mug, the guest's shirt.
        Cart::for_user(1)
            .await
            .unwrap()
            .assert_has(&shirt, 2)
            .assert_has(&mug, 3)
            .assert_has(&cap, 1)
            .assert_subtotal(usd("81.00"));
    })
    .await;
}

#[tokio::test]
async fn a_login_on_several_servers_at_once_merges_once() {
    let shop = shop(3).await;
    let hat = Item::new("race-hat", "Hat", usd("5.00"));
    let scarf = Item::new("race-scarf", "Scarf", usd("5.00"));
    let glove = Item::new("race-glove", "Glove", usd("5.00"));
    let guest = shop.apps[0].post("/cart/race-scarf/1").await;
    let guest = shop.apps[0]
        .post("/cart/race-glove/2")
        .with_cookies_from(&guest)
        .await;
    let token = token_of(&guest);
    let mine = shop.apps[1]
        .post("/cart/race-hat/1")
        .acting_as(&user(1))
        .await;
    let expected = format!("{} 4 USD", cart_of(&mine.text()));

    // Each server has sessions of its own, so each request brings the guest's token.
    let logins: Vec<_> = (0..24)
        .map(|i| {
            let (app, token) = (shop.apps[i % 3].clone(), token.clone());
            tokio::spawn(async move {
                let request = app.get("/cart").with_session(json!({ TOKEN: token }));
                request.acting_as(&user(1)).await.text()
            })
        })
        .collect();
    for login in logins {
        assert_eq!(login.await.unwrap(), expected, "each sees the merged cart");
    }
    assert_eq!(carts(&shop).await, 1);
    shop.on(0, async || {
        let cart = Cart::for_user(1).await.unwrap();
        cart.assert_has(&hat, 1)
            .assert_has(&scarf, 1)
            .assert_has(&glove, 2);
        assert_eq!(cart.lines.iter().count(), 3, "each line once");
    })
    .await;
}

#[tokio::test]
async fn a_merge_prices_the_guests_lines_again_in_the_users_currency() {
    let shop = shop(1).await;
    let app = &shop.apps[0];
    let shirt = Item::new("reprice-shirt", "Shirt", Money::of("20.00", "EUR").unwrap());
    let mug = Item::new("reprice-mug", "Mug", Money::of("9.00", "EUR").unwrap());
    let cap = Item::new("reprice-cap", "Cap", usd("5.00"));
    let guest = app.post("/cart/reprice-shirt/2?currency=EUR").await;
    assert!(guest.text().ends_with(" 2 EUR"));
    let guest = app
        .post("/cart/reprice-mug/1")
        .with_cookies_from(&guest)
        .await;
    let mine = app.post("/cart/reprice-cap/1").acting_as(&user(1)).await;
    Item::set_price("reprice-shirt", usd("22.00"));
    Item::remove("reprice-mug");

    let login = app
        .get("/merged")
        .with_cookies_from(&guest)
        .acting_as(&user(1))
        .await;
    assert_eq!(login.text(), r#"lowered [] dropped ["Mug"]"#);
    let after = app
        .get("/cart")
        .with_cookies_from(&login)
        .acting_as(&user(1))
        .await;
    assert_eq!(after.text(), format!("{} 3 USD", cart_of(&mine.text())));
    shop.on(0, async || {
        Cart::for_user(1)
            .await
            .unwrap()
            .assert_has(&shirt, 2)
            .assert_missing(&mug)
            .assert_has(&cap, 1)
            .assert_subtotal(usd("49.00"));
    })
    .await;
}

#[tokio::test]
async fn an_empty_user_cart_takes_the_guests_currency_and_codes() {
    let shop = shop(1).await;
    let app = &shop.apps[0];
    let scarf = Item::new("empty-scarf", "Scarf", Money::of("5.00", "EUR").unwrap());
    let guest = app.post("/cart/empty-scarf/1?currency=EUR").await;
    let id = cart_of(&guest.text());
    shop.on(0, async || {
        update!(Cart::query().filter(Cart::id.eq(id)) { codes: db::Json(vec!["WELCOME".to_owned()]) })
            .await
            .unwrap();
    })
    .await;

    let login = app
        .get("/cart?currency=USD")
        .with_cookies_from(&guest)
        .acting_as(&user(1))
        .await;
    assert!(login.text().ends_with(" 1 EUR"), "{}", login.text());
    shop.on(0, async || {
        let cart = Cart::for_user(1).await.unwrap();
        assert_eq!(cart.codes.0, ["WELCOME"]);
        cart.assert_has(&scarf, 1);
    })
    .await;
}

#[tokio::test]
async fn a_merge_that_fails_keeps_the_guests_cart_for_the_next_request() {
    let shop = shop(1).await;
    let app = &shop.apps[0];
    // Priced in euros alone, so pricing it in the user's dollars fails.
    let _scarf = Item::new("failed-scarf", "Scarf", Money::of("5.00", "EUR").unwrap());
    let _cap = Item::new("failed-cap", "Cap", usd("5.00"));
    let guest = app.post("/cart/failed-scarf/1?currency=EUR").await;
    let token = token_of(&guest);
    let mine = app.post("/cart/failed-cap/1").acting_as(&user(1)).await;
    let id = cart_of(&mine.text());

    let login = app
        .get("/cart")
        .with_cookies_from(&guest)
        .acting_as(&user(1))
        .await;
    assert_eq!(
        login.text(),
        format!("{id} 1 USD"),
        "the user's cart, unmerged"
    );
    login.assert_session_has(TOKEN, &token);
    assert_eq!(carts(&shop).await, 2);

    Item::set_price("failed-scarf", usd("6.00"));
    let next = app
        .get("/cart")
        .with_cookies_from(&login)
        .acting_as(&user(1))
        .await;
    assert_eq!(next.text(), format!("{id} 2 USD"));
    next.assert_session_missing(TOKEN);
    assert_eq!(carts(&shop).await, 1);
}

#[tokio::test]
async fn a_merge_drops_the_guests_newest_lines_past_250() {
    let shop = shop(1).await;
    let app = &shop.apps[0];
    let (a, x) = (
        Item::new("most-a", "A", usd("1.00")),
        Item::new("most-x", "X", usd("1.00")),
    );
    let (b, c) = (
        Item::new("most-b", "B", usd("1.00")),
        Item::new("most-c", "C", usd("1.00")),
    );
    shop.on(0, async || {
        let mut cart = Cart::for_user(1).await.unwrap();
        cart.add(&a, 1).await.unwrap();
        for n in 0..248 {
            cart.add(&x, 1)
                .options([("n", n.to_string())])
                .await
                .unwrap();
        }
    })
    .await;
    let guest = app.post("/cart/most-a/2").await;
    let guest = app.post("/cart/most-b/1").with_cookies_from(&guest).await;
    let guest = app.post("/cart/most-c/1").with_cookies_from(&guest).await;

    let login = app
        .get("/merged")
        .with_cookies_from(&guest)
        .acting_as(&user(1))
        .await;
    assert_eq!(login.text(), r#"lowered [] dropped ["C"]"#);
    let after = app
        .get("/merged")
        .with_cookies_from(&login)
        .acting_as(&user(1))
        .await;
    assert_eq!(after.text(), "none", "only the request that merged has it");
    shop.on(0, async || {
        let cart = Cart::for_user(1).await.unwrap();
        assert_eq!(cart.lines.iter().count(), 250);
        cart.assert_has(&a, 2).assert_has(&b, 1).assert_missing(&c);
    })
    .await;
}

#[tokio::test]
async fn prune_deletes_the_carts_kept_past_their_days() {
    let shop = shop(1).await;
    let app = &shop.apps[0];
    let shirt = Item::new("prune-shirt", "Shirt", usd("1.00"));
    let made = async |user| {
        let mut cart = Cart::for_user(user).await.unwrap();
        cart.add(&shirt, 1).await.unwrap();
        cart.id
    };
    let (_a, b, c) = shop
        .on(0, async || (made(1).await, made(2).await, made(3).await))
        .await;
    app.travel(31.days());
    let (d, now) = shop
        .on(0, async || (made(4).await, laravel::now().timestamp()))
        .await;
    shop.on(0, async || {
        // Checked out 31 days ago but changed since: its checkout counts.
        update!(Cart::query().filter(Cart::id.eq(b)) {
            checked_out_at: now.minus(31.days()),
            updated_at: now,
        })
        .await
        .unwrap();
        // Unchanged for 31 days but checked out today.
        update!(Cart::query().filter(Cart::id.eq(c)) {
            checked_out_at: now,
            updated_at: now.minus(31.days()),
        })
        .await
        .unwrap();
    })
    .await;

    app.command("cart:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("Deleted 2 carts.");
    let (mut kept, lines) = shop
        .on(0, async || {
            let ids = db::table("carts").pluck::<i64>("id").await.unwrap();
            (ids, CartLine::query().count().await.unwrap())
        })
        .await;
    kept.sort_unstable();
    assert_eq!((kept, lines), (vec![c, d], 2), "their lines go with them");
    app.command("cart:prune")
        .await
        .assert_error_output_contains("Deleted 0 carts.");
}

#[tokio::test]
async fn prunes_on_several_servers_delete_each_cart_once_and_keep_one_changed_meanwhile() {
    const CARTS: i64 = 520;
    let shop = shop(3).await;
    let (shirt, sock) = (
        Item::new("pr-shirt", "Shirt", usd("1.00")),
        Item::new("pr-sock", "Sock", usd("1.00")),
    );
    shop.on(0, async || {
        for user in 0..CARTS {
            Cart::for_user(user)
                .await
                .unwrap()
                .add(&shirt, 1)
                .await
                .unwrap();
        }
    })
    .await;
    for app in &shop.apps {
        app.travel(31.days());
    }
    let prune = |i: usize| {
        let app = shop.apps[i].clone();
        tokio::spawn(async move { deleted(app.command("cart:prune").await.error_output()) })
    };
    let (first, second) = (prune(0), prune(1));
    let adds = shop
        .race(60, |i| {
            let sock = sock.clone();
            Box::pin(async move {
                let mut cart = Cart::for_user(300 + i).await?;
                cart.add(&sock, 1).await
            })
        })
        .await;
    let deleted = first.await.unwrap() + second.await.unwrap();

    let cutoff = shop.apps[0]
        .scope(async || laravel::now().minus(30.days()))
        .await;
    let (kept, lost) = shop
        .on(0, async || {
            let kept = Cart::query()
                .filter(Cart::created_at.lt(cutoff))
                .count()
                .await
                .unwrap();
            let mut lost = 0;
            for line in adds.iter().flatten() {
                let found = Cart::query()
                    .filter(Cart::id.eq(line.cart_id))
                    .count()
                    .await
                    .unwrap();
                lost += u64::from(found == 0);
            }
            (kept, lost)
        })
        .await;
    assert_eq!(lost, 0, "an add the prune raced kept its cart");
    assert_eq!(deleted + kept, CARTS as u64, "each cart deleted once");
    let again = shop.apps[2].command("cart:prune").await;
    again.assert_error_output_contains("Deleted 0 carts.");
}

#[tokio::test]
async fn prune_is_scheduled_hourly() {
    let shop = shop(1).await;
    let listed = shop.apps[0].command("schedule:list --json").await;
    let tasks: Vec<serde_json::Value> = serde_json::from_str(listed.output().trim()).unwrap();
    let prune = tasks
        .iter()
        .find(|task| {
            task["command"]
                .as_str()
                .is_some_and(|command| command.contains("cart:prune"))
        })
        .unwrap_or_else(|| panic!("{tasks:?}"));
    assert_eq!(prune["expression"], "0 * * * *");
}

#[tokio::test]
async fn the_current_cart_needs_a_request() {
    let shop = shop(1).await;
    let outside = shop
        .on(0, async || Cart::current().await.unwrap_err())
        .await;
    assert_eq!(error(&outside), Error::NoCurrentCart);
    let provider = format!("{:?}", CartServiceProvider::new().user::<User>());
    assert!(provider.contains("user: true"), "{provider}");
}

#[tokio::test]
async fn a_change_that_writes_what_is_there_finds_its_cart() {
    // MySQL counts an update that writes what's there as no row: on a stopped clock each change
    // locks its cart with the `updated_at` it has, and the last sets the quantity the line has.
    let shop = shop(1).await;
    shop.apps[0].freeze_time();
    let count = shop
        .on(0, async || {
            let mug = Item::new("still-mug", "Mug", usd("12.00"));
            let mut cart = Cart::for_user(1).await.unwrap();
            let line = cart.add(&mug, 1).await.unwrap();
            cart.add(&mug, 1).await.unwrap();
            cart.set_quantity(line.id, 2).await.unwrap();
            cart.count()
        })
        .await;
    assert_eq!(count, 2);
}

thread_local! {
    static CATCHING: Cell<bool> = const { Cell::new(false) };
    static CAUGHT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The panic `check` made, after the file it was reported in.
fn panic_of(check: impl FnOnce()) -> String {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let others = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !CATCHING.get() {
                return others(info);
            }
            let file = info.location().map_or("", |location| location.file());
            let message = info.payload_as_str().unwrap_or_default();
            CAUGHT.set(Some(format!("{file}: {message}")));
        }));
    });
    CATCHING.set(true);
    let panicked = panic::catch_unwind(panic::AssertUnwindSafe(check)).is_err();
    CATCHING.set(false);
    assert!(panicked, "the check passed");
    CAUGHT.take().unwrap()
}

#[tokio::test]
async fn an_assertion_that_fails_names_the_caller_and_the_lines() {
    let shop = shop(1).await;
    let shirt = Item::new("assert-shirt", "Shirt", usd("19.00"));
    let mug = Item::new("assert-mug", "Mug", usd("8.50"));
    shop.on(0, async || {
        let mut cart = Cart::for_user(1).await.unwrap();
        let empty = cart.clone();
        cart.add(&shirt, 2).await.unwrap();
        cart.assert_has(&shirt, 2)
            .assert_missing(&mug)
            .assert_count(2)
            .assert_subtotal(usd("38.00"));
        empty.assert_empty();

        let lines = format!("Its lines: items assert-shirt x 2 at {}.", usd("19.00"));
        let failed = [
            (
                panic_of(|| _ = cart.assert_has(&shirt, 3)),
                "The cart has 2 of items assert-shirt, not 3.",
            ),
            (
                panic_of(|| _ = cart.assert_missing(&shirt)),
                "The cart has 2 of items assert-shirt, not none.",
            ),
            (
                panic_of(|| _ = cart.assert_count(1)),
                "The cart has 2 units, not 1.",
            ),
            (
                panic_of(|| _ = cart.assert_subtotal(usd("1.00"))),
                "The cart's subtotal is 38.00 USD, not 1.00 USD.",
            ),
            (
                panic_of(|| _ = cart.assert_empty()),
                "The cart isn't empty.",
            ),
        ];
        for (message, says) in failed {
            assert_eq!(message, format!("tests/sessions.rs: {says} {lines}"));
        }
        let message = panic_of(|| _ = empty.assert_has(&shirt, 1));
        assert_eq!(
            message,
            "tests/sessions.rs: The cart has 0 of items assert-shirt, not 1. It has no lines."
        );
    })
    .await;
}

/// Adds variant `variant`, which holds its stock.
#[cfg(feature = "inventory")]
async fn hold(Params((variant, quantity)): Params<(String, i64)>) -> laravel::Result<String> {
    use laravel_inventory::Variant;
    let variant = Variant::find_buyable(&variant)
        .await?
        .expect("the test's variant");
    let mut cart = Cart::current().await?;
    cart.add(&variant, quantity).await?;
    Ok(reply(&cart))
}

#[cfg(feature = "inventory")]
#[tokio::test]
async fn a_first_add_past_the_stock_writes_no_cart_and_puts_nothing_in_the_session() {
    use laravel_inventory::testing::{assert_held, variant};
    let shop = shop(1).await;
    let app = &shop.apps[0];
    let variant = shop.on(0, async || variant(10).await).await;
    let refused = app.post(format!("/hold/{}/11", variant.id)).await;
    refused.assert_status(409).assert_session_missing(TOKEN);
    assert_eq!(carts(&shop).await, 0);
    shop.on(0, async || assert_held(&variant, 0).await).await;
}

#[cfg(feature = "inventory")]
#[tokio::test]
async fn a_merge_gives_back_the_guests_holds_and_holds_their_lines_for_the_user() {
    use laravel_inventory::HoldsStock;
    use laravel_inventory::testing::{assert_held, variant};
    let shop = shop(1).await;
    let app = &shop.apps[0];
    let variant = shop.on(0, async || variant(5).await).await;
    let guest = app.post(format!("/hold/{}/2", variant.id)).await;
    shop.on(0, async || assert_held(&variant, 2).await).await;

    let login = app
        .get("/cart")
        .with_cookies_from(&guest)
        .acting_as(&user(1))
        .await;
    assert!(login.text().ends_with(" 2 USD"), "{}", login.text());
    shop.on(0, async || {
        assert_held(&variant, 2).await;
        let cart = Cart::for_user(1).await.unwrap();
        let hold = cart
            .hold_of(&variant)
            .await
            .unwrap()
            .map(|hold| hold.quantity);
        assert_eq!(hold, Some(2), "the user's cart holds the guest's line");
    })
    .await;
}

#[cfg(feature = "inventory")]
#[tokio::test]
async fn a_merge_lowers_the_lines_to_the_stock_left_newest_first() {
    use laravel_inventory::testing::{assert_held, expire, variant};
    use laravel_inventory::{HoldsStock, Inventory};
    let shop = shop(1).await;
    let app = &shop.apps[0];
    let (shirt, cap) = shop
        .on(0, async || {
            let (shirt, cap) = (variant(4).await, variant(1).await);
            let mut mine = Cart::for_user(1).await.unwrap();
            mine.add(&shirt, 1).options([("size", "M")]).await.unwrap();
            (shirt, cap)
        })
        .await;
    let guest = app.post(format!("/hold/{}/2", shirt.id)).await;
    let guest = app
        .post(format!("/hold/{}/1", cap.id))
        .with_cookies_from(&guest)
        .await;
    // The guest's holds run out, and other customers take the stock.
    let id = cart_of(&guest.text());
    shop.on(0, async || {
        let cart = Cart::query().filter(Cart::id.eq(id)).first().await;
        for hold in cart.unwrap().unwrap().holds().get().await.unwrap() {
            expire(&hold).await;
        }
        assert_eq!(Inventory::sweep().await.unwrap(), 2);
        Cart::for_user(2)
            .await
            .unwrap()
            .add(&shirt, 2)
            .await
            .unwrap();
        Cart::for_user(3).await.unwrap().add(&cap, 1).await.unwrap();
    })
    .await;

    let login = app
        .get("/merged")
        .with_cookies_from(&guest)
        .acting_as(&user(1))
        .await;
    assert_eq!(
        login.text(),
        r#"lowered [("Test product", 2, 1), ("Test product", 1, 0)] dropped []"#
    );
    login.assert_session_missing(TOKEN);
    shop.on(0, async || {
        let cart = Cart::for_user(1).await.unwrap();
        cart.assert_has(&shirt, 2).assert_missing(&cap);
        let sizes: Vec<_> = (cart.lines.iter())
            .map(|line| (line.options.get("size").cloned(), line.quantity))
            .collect();
        assert_eq!(
            sizes,
            [(Some("M".to_owned()), 1), (None, 1)],
            "the guest's newer line is lowered"
        );
        assert_held(&shirt, 4).await;
        assert_held(&cap, 1).await;
    })
    .await;
}

#[cfg(feature = "inventory")]
#[tokio::test]
async fn pruning_a_cart_gives_back_its_holds() {
    use laravel_inventory::HoldsStock;
    use laravel_inventory::testing::{assert_held, variant};
    let shop = shop(1).await;
    let variant = shop
        .on(0, async || {
            let variant = variant(5).await;
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&variant, 2).await.unwrap();
            cart.hold(&variant, 2).await.unwrap();
            assert_held(&variant, 2).await;
            variant
        })
        .await;
    shop.apps[0].travel(31.days());
    shop.apps[0]
        .command("cart:prune")
        .await
        .assert_error_output_contains("Deleted 1 cart.");
    shop.on(0, async || assert_held(&variant, 0).await).await;
}

/// Shop 1 or 2's cart, with item `item` added when there's one.
#[cfg(feature = "organization")]
async fn at_shop(Params((shop, item)): Params<(i64, String)>) -> laravel::Result<String> {
    let shop = common::organization(shop, if shop == 1 { "Bow" } else { "Leith" });
    shop.execute(|| async {
        let mut cart = Cart::current().await?;
        if let Some(item) = Item::find_buyable(&item).await? {
            cart.add(&item, 1).await?;
        }
        Ok(reply(&cart))
    })
    .await
}

/// One server with laravel-organization's guard on too.
#[cfg(feature = "organization")]
async fn shops() -> Cluster {
    cluster_of(1, |builder| {
        app(builder
            .with_env("ORGANIZATION_PROJECTS", "false")
            .with_providers(|providers| {
                providers.add(laravel_organization::OrganizationServiceProvider::<User>::new());
            }))
    })
    .await
}

#[cfg(feature = "organization")]
#[tokio::test]
async fn a_guests_cart_belongs_to_the_shop_it_was_made_in() {
    let shops = shops().await;
    let app = &shops.apps[0];
    let _shirt = Item::new("shops-shirt", "Shirt", usd("19.00"));
    let made = app.post("/shops/1/shops-shirt").await;
    let id = cart_of(&made.text());
    let again = app.post("/shops/1/none").with_cookies_from(&made).await;
    assert_eq!(again.text(), format!("{id} 1 USD"));
    let elsewhere = app.post("/shops/2/none").with_cookies_from(&made).await;
    assert_eq!(elsewhere.text(), "0 0 USD");
}

#[cfg(feature = "organization")]
#[tokio::test]
async fn a_login_merges_each_shops_guest_cart_at_that_shop() {
    let shops = shops().await;
    let app = &shops.apps[0];
    let _shirt = Item::new("shops-login-shirt", "Shirt", usd("19.00"));
    let mut guest = app.post("/shops/1/shops-login-shirt").await;
    for _ in 0..2 {
        guest = (app.post("/shops/2/shops-login-shirt"))
            .with_cookies_from(&guest)
            .await;
    }
    let token = token_of(&guest);

    let bow = (app.post("/shops/1/none"))
        .with_cookies_from(&guest)
        .acting_as(&user(1))
        .await;
    assert!(bow.text().ends_with(" 1 USD"), "{}", bow.text());
    bow.assert_session_has(TOKEN, &token);
    let leith = (app.post("/shops/2/none"))
        .with_cookies_from(&bow)
        .acting_as(&user(1))
        .await;
    assert!(leith.text().ends_with(" 2 USD"), "{}", leith.text());
    leith.assert_session_missing(TOKEN);
    let guests = shops
        .on(0, async || {
            let guests = Cart::query().filter(Cart::user_id.is_null()).count();
            laravel_organization::without_organization_scope(guests)
                .await
                .unwrap()
        })
        .await;
    assert_eq!(guests, 0);
}

#[cfg(feature = "organization")]
#[tokio::test]
async fn prune_deletes_every_shops_old_carts() {
    let shops = shops().await;
    let shirt = Item::new("shops-prune-shirt", "Shirt", usd("1.00"));
    shops
        .on(0, async || {
            for (id, name) in [(1, "Bow"), (2, "Leith")] {
                common::organization(id, name)
                    .execute(|| async {
                        Cart::for_user(1).await?.add(&shirt, 1).await?;
                        Ok::<_, laravel::Error>(())
                    })
                    .await
                    .unwrap();
            }
        })
        .await;
    shops.apps[0].travel(31.days());
    shops.apps[0]
        .command("cart:prune")
        .await
        .assert_error_output_contains("Deleted 2 carts.");
}
