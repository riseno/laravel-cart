//! With laravel-organization's guard on, as an app with its `OrganizationServiceProvider` has it:
//! each shop has carts of its own, and a cart or line id from another shop reaches nothing.

#![cfg(feature = "organization")]

mod common;

use common::{Cluster, cluster_of, error, organization, usd};
use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::PasswordHash;
use laravel::model::model;
use laravel_cart::prelude::*;
use laravel_organization::OrganizationServiceProvider;
use laravel_organization::prelude::*;

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
}

impl HasOrganizations for User {}

/// One app with both providers.
async fn shops() -> Cluster {
    cluster_of(1, |app| {
        app.with_env("ORGANIZATION_PROJECTS", "false")
            .with_providers(|providers| {
                providers.add(OrganizationServiceProvider::<User>::new());
                providers.add(CartServiceProvider::new());
            })
    })
    .await
}

#[tokio::test]
async fn a_shop_reaches_its_own_carts_alone() {
    let (bow, leith) = (organization(1, "Bow"), organization(2, "Leith"));
    let shirt = Item::new("shop-shirt", "Shirt", usd("19.00"));
    let cluster = shops().await;
    cluster
        .on(0, async || {
            let shirt = &shirt;
            let add = |quantity| async move {
                let mut cart = Cart::for_user(42).await?;
                let line = cart.add(shirt, quantity).await?;
                Ok::<_, laravel::Error>((cart, line))
            };
            let (bows, _) = bow.execute(|| add(1)).await.unwrap();
            let (leiths, leiths_line) = leith.execute(|| add(2)).await.unwrap();
            assert_ne!(bows.id, leiths.id, "one customer, a cart at each shop");

            bow.execute(|| async {
                let mut cart = Cart::for_user(42).await?;
                assert_eq!((cart.id, cart.count()), (bows.id, 1));
                let refused = cart.set_quantity(leiths_line.id, 9).await.unwrap_err();
                assert_eq!(
                    error(&refused),
                    Error::LineNotFound {
                        line: leiths_line.id
                    }
                );
                assert!(
                    cart.remove(leiths_line.id)
                        .await
                        .unwrap_err()
                        .is_line_not_found()
                );

                // A cart with another shop's id, as a form or a session could forge it.
                let mut forged = cart.clone();
                forged.id = leiths.id;
                assert!(forged.add(shirt, 1).await.unwrap_err().is_closed());
                assert!(forged.clear().await.unwrap_err().is_closed());
                forged.organization_id = leiths.organization_id;
                assert!(forged.add(shirt, 1).await.unwrap_err().is_closed());
                let mut odd = cart.clone();
                odd.organization_id = leiths.organization_id;
                let line = odd.add(shirt, 1).await?;
                assert_eq!(
                    (line.cart_id, line.organization_id),
                    (bows.id, bows.organization_id),
                    "the shop's own line, whatever the cart says"
                );
                Ok::<_, laravel::Error>(())
            })
            .await
            .unwrap();

            let outside = Cart::for_user(42).await.unwrap();
            assert!(outside.is_empty(), "outside a shop, none of a shop's carts");
            let leiths = leith.execute(|| Cart::for_user(42)).await.unwrap();
            assert_eq!(leiths.count(), 2, "Leith's cart, untouched");
        })
        .await;
}
