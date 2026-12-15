//! Every feature at once, as a shop runs them: a variant's stock held, a code, an address and a
//! shipping option, and a checkout whose order takes the holds, the code and the option.

#![cfg(all(feature = "inventory", feature = "discount", feature = "shipping"))]

mod common;

use common::{Cluster, cluster_of, usd};
use laravel::model::model;
use laravel_cart::prelude::*;
use laravel_discount::{Discount, DiscountError, DiscountServiceProvider, RedeemsDiscounts};
use laravel_inventory::testing::{assert_held, variant};
use laravel_inventory::{HoldsStock, InventoryError, InventoryServiceProvider};
use laravel_shipping_calculator::{Address, Shipping, ShippingError, ShippingServiceProvider};

/// `n` servers with every provider, quoting with the `fake` driver: Standard at 5.00.
async fn shop(n: usize) -> Cluster {
    cluster_of(n, |app| {
        app.with_envs([
            ("SHIPPING_DRIVER", "fake"),
            ("SHIPPING_FALLBACK", "none"),
            ("SHIPPING_CACHE_MINUTES", "0"),
        ])
        .with_providers(|providers| {
            providers.add(InventoryServiceProvider::new());
            providers.add(DiscountServiceProvider::new());
            providers.add(ShippingServiceProvider::new());
            providers.add(CartServiceProvider::new());
        })
    })
    .await
}

/// The order a checkout makes, as laravel-orders' does: it takes the cart's holds and reserves
/// its codes. It needs no table, as holds and redemptions keep only its table's name and its id.
#[model]
struct Order {
    id: i64,
}

impl HoldsStock for Order {}
impl RedeemsDiscounts for Order {}

fn order() -> Order {
    Order {
        id: 1,
        __connection: Default::default(),
    }
}

#[tokio::test]
async fn a_checkout_hands_the_holds_the_code_and_the_option_to_the_order() {
    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            Discount::code("SHOP10").percent(10).await.unwrap();
            let shirt = variant(5).await;
            let mut cart = Cart::for_user(42).await.unwrap();
            // Each package's checks, in scope together with the cart's.
            assert!(cart.add(&shirt, 6).await.unwrap_err().is_not_enough_stock());
            cart.add(&shirt, 2).await.unwrap();
            assert_held(&shirt, 2).await;
            assert!(
                cart.apply_code("NOPE")
                    .await
                    .unwrap_err()
                    .is_code_not_found()
            );
            cart.apply_code("shop10").await.unwrap();
            assert!(
                cart.shipping_options()
                    .await
                    .unwrap_err()
                    .is_invalid_input()
            );
            let london = Address::new("gb").city("London");
            cart.ship_to(london.clone()).await.unwrap();
            assert_eq!(cart.address(), Some(london));
            assert!(
                cart.choose_shipping("nope")
                    .await
                    .unwrap_err()
                    .is_option_gone()
            );
            let standard = cart.shipping_options().await.unwrap().options[0].clone();
            cart.choose_shipping(&standard.id).await.unwrap();

            let declined = cart.checkout(async |checkout: Checkout| -> laravel::Result<()> {
                checkout.cart.transfer_holds_to(&order()).await?;
                order().reserve_discounts(&checkout.pricing).await?;
                Err(laravel::Error::msg("the card was declined"))
            });
            assert_eq!(
                declined.await.unwrap_err().to_string(),
                "the card was declined"
            );
            assert_eq!(
                cart.holds().count().await.unwrap(),
                1,
                "the cart keeps its hold"
            );
            assert_eq!(order().holds().count().await.unwrap(), 0);
            assert_eq!(order().redemptions().count().await.unwrap(), 0);

            let (holds, codes, totals, option) = cart
                .checkout(async |checkout: Checkout| {
                    let holds = checkout.cart.transfer_holds_to(&order()).await?;
                    let codes = order().reserve_discounts(&checkout.pricing).await?;
                    let (shipment, chosen) =
                        (checkout.shipment.unwrap(), checkout.shipping.unwrap());
                    let option = Shipping::confirm(&shipment, &chosen).await?;
                    Ok((holds.len(), codes.len(), checkout.totals, option))
                })
                .await
                .unwrap();
            assert_eq!((holds, codes, option), (1, 1, standard));
            assert_eq!(
                (
                    totals.subtotal,
                    totals.discount,
                    totals.shipping,
                    totals.total
                ),
                (usd("20.00"), usd("2.00"), Some(usd("5.00")), usd("23.00"))
            );
            assert!(cart.checked_out_at.is_some());
            assert_held(&shirt, 2).await;
            assert_eq!(cart.holds().count().await.unwrap(), 0);
            assert_eq!(order().holds().count().await.unwrap(), 1);
            assert_eq!(order().redemptions().count().await.unwrap(), 1);
        })
        .await;
}
