//! Cross-gateway device auth against a real shared Postgres. Needs `OXIDITE_TEST_POSTGRES_URL`
//! (skipped with a notice otherwise). Two independent `DeviceStore`s with separate connection pools
//! stand in for two gateway processes.

use oxidite_server::devices::{DeviceAuthError, DeviceStore};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

async fn two_gateways() -> Option<(DeviceStore, DeviceStore, String)> {
    let Ok(url) = std::env::var("OXIDITE_TEST_POSTGRES_URL") else {
        eprintln!("skipping: OXIDITE_TEST_POSTGRES_URL not set");
        return None;
    };
    let a = DeviceStore::open_postgres(&url)
        .await
        .expect("gateway A store");
    let b = DeviceStore::open_postgres(&url)
        .await
        .expect("gateway B store");
    // Unique user per test so tests sharing one database cannot see each other's rows.
    Some((a, b, format!("user-{}", Uuid::new_v4())))
}

#[tokio::test]
async fn device_enrolled_on_one_gateway_authenticates_on_the_other() {
    let Some((a, b, user)) = two_gateways().await else {
        return;
    };

    let grant = a
        .issue_enrollment_grant(&user, Duration::from_secs(60))
        .await
        .unwrap();
    // The grant was issued on A but is redeemed on B.
    let enrolled = b.enroll(&grant, "phone").await.unwrap();
    assert_eq!(enrolled.user_id, user);
    assert!(enrolled.token.starts_with("od1."));

    let on_a = a
        .authenticate(&enrolled.token)
        .await
        .expect("A accepts B's device");
    let on_b = b
        .authenticate(&enrolled.token)
        .await
        .expect("B accepts its own device");
    assert_eq!(on_a.device_id, enrolled.device_id);
    assert_eq!(on_a, on_b);

    let listed = a.list_for_user(&user).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].label, "phone");
    assert!(
        listed[0].last_seen_at_secs.is_some(),
        "last_seen written through to shared DB"
    );
}

#[tokio::test]
async fn revocation_on_one_gateway_takes_effect_on_the_other_immediately() {
    let Some((a, b, user)) = two_gateways().await else {
        return;
    };
    let grant = a
        .issue_enrollment_grant(&user, Duration::from_secs(60))
        .await
        .unwrap();
    let dev = a.enroll(&grant, "laptop").await.unwrap();
    assert!(b.authenticate(&dev.token).await.is_ok());
    assert!(!b.is_revoked(dev.device_id).await.unwrap());

    a.revoke(&user, dev.device_id).await.unwrap();

    assert!(b.is_revoked(dev.device_id).await.unwrap());
    assert!(matches!(
        b.authenticate(&dev.token).await,
        Err(DeviceAuthError::Unauthorized)
    ));
    assert!(b.list_for_user(&user).await.unwrap().is_empty());
}

#[tokio::test]
async fn revoke_is_scoped_to_the_owning_user() {
    let Some((a, b, user)) = two_gateways().await else {
        return;
    };
    let grant = a
        .issue_enrollment_grant(&user, Duration::from_secs(60))
        .await
        .unwrap();
    let dev = a.enroll(&grant, "tablet").await.unwrap();
    let err = b.revoke("someone-else", dev.device_id).await.unwrap_err();
    assert!(matches!(err, DeviceAuthError::Unauthorized), "{err:?}");
    assert!(b.authenticate(&dev.token).await.is_ok());
    assert!(matches!(
        b.revoke(&user, Uuid::new_v4()).await,
        Err(DeviceAuthError::NotFound)
    ));
}

#[tokio::test]
async fn a_grant_is_single_use_across_gateways_even_under_concurrency() {
    let Some((a, b, user)) = two_gateways().await else {
        return;
    };
    let (a, b) = (Arc::new(a), Arc::new(b));
    let grant = a
        .issue_enrollment_grant(&user, Duration::from_secs(60))
        .await
        .unwrap();

    let mut tasks = Vec::new();
    for i in 0..8 {
        let store = if i % 2 == 0 { a.clone() } else { b.clone() };
        let grant = grant.clone();
        tasks.push(tokio::spawn(
            async move { store.enroll(&grant, "racer").await },
        ));
    }
    let (mut ok, mut invalid) = (0, 0);
    for t in tasks {
        match t.await.unwrap() {
            Ok(_) => ok += 1,
            Err(DeviceAuthError::InvalidGrant) => invalid += 1,
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }
    assert_eq!(
        (ok, invalid),
        (1, 7),
        "single-use grant redeemed more than once"
    );
    assert_eq!(a.list_for_user(&user).await.unwrap().len(), 1);
}

#[tokio::test]
async fn expired_and_unknown_grants_are_rejected() {
    let Some((a, b, user)) = two_gateways().await else {
        return;
    };
    let grant = a
        .issue_enrollment_grant(&user, Duration::from_millis(100))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(matches!(
        b.enroll(&grant, "late").await,
        Err(DeviceAuthError::InvalidGrant)
    ));
    assert!(matches!(
        b.enroll("eg_nope", "x").await,
        Err(DeviceAuthError::InvalidGrant)
    ));
    assert!(a.list_for_user(&user).await.unwrap().is_empty());
}

#[tokio::test]
async fn bootstrap_token_registered_on_both_gateways_enrolls_once_cluster_wide() {
    let Some((a, b, _)) = two_gateways().await else {
        return;
    };
    let bootstrap = format!("bootstrap-{}", Uuid::new_v4());
    // Both gateways register the same OXIDITE_TOKEN at boot; registration is idempotent.
    a.register_bootstrap_grant(&bootstrap, "admin").await;
    b.register_bootstrap_grant(&bootstrap, "admin").await;

    let dev = a.enroll(&bootstrap, "first browser").await.unwrap();
    assert_eq!(dev.user_id, "admin");
    assert!(matches!(
        b.enroll(&bootstrap, "second browser").await,
        Err(DeviceAuthError::InvalidGrant)
    ));
    assert!(b.authenticate(&dev.token).await.is_ok());
}

#[tokio::test]
async fn secrets_and_grants_are_stored_hashed_only() {
    let Some((a, _b, user)) = two_gateways().await else {
        return;
    };
    let grant = a
        .issue_enrollment_grant(&user, Duration::from_secs(60))
        .await
        .unwrap();
    let dev = a.enroll(&grant, "x").await.unwrap();
    let secret = dev.token.rsplit('.').next().unwrap().to_string();

    let hashes = a.debug_get_all_hashes_for_test().await.unwrap();
    assert!(
        hashes
            .iter()
            .all(|h| !h.contains(&secret) && h.starts_with("$argon2id$"))
    );

    // A still-unredeemed grant lives in the shared DB only as a SHA-256 digest, never as the raw token.
    let pending = a
        .issue_enrollment_grant(&user, Duration::from_secs(60))
        .await
        .unwrap();
    let url = std::env::var("OXIDITE_TEST_POSTGRES_URL").unwrap();
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    let stored: Vec<String> =
        sqlx::query_scalar("SELECT token_hash FROM enrollment_grants WHERE user_id = $1")
            .bind(&user)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        stored.len(),
        1,
        "the redeemed grant must be gone, the pending one present"
    );
    assert_ne!(stored[0], pending);
    assert_eq!(stored[0].len(), 64);
    assert!(stored[0].chars().all(|c| c.is_ascii_hexdigit()));
}

#[tokio::test]
async fn concurrent_gateway_boot_migrations_do_not_race() {
    let Ok(url) = std::env::var("OXIDITE_TEST_POSTGRES_URL") else {
        eprintln!("skipping: OXIDITE_TEST_POSTGRES_URL not set");
        return;
    };
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let url = url.clone();
        tasks.push(tokio::spawn(async move {
            DeviceStore::open_postgres(&url).await.map(|_| ())
        }));
    }
    for t in tasks {
        t.await.unwrap().expect("open_postgres");
    }
}
