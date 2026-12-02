//! Run with private_fixture.py's disposable TLS PostgreSQL server.
use datastratum_postgres::{
    Config, Session,
    private_fixture::{inspect, sample},
};
use std::{env, fs, path::PathBuf};
struct Fixture {
    dir: PathBuf,
    port: u16,
}
impl Fixture {
    fn load() -> Self {
        Self {
            dir: PathBuf::from(env::var_os("DS_FIXTURE_RECIPE_DIR").unwrap()),
            port: env::var("DS_FIXTURE_RECIPE_PORT").unwrap().parse().unwrap(),
        }
    }
    async fn login(&self, name: &str) -> Session {
        let mut c = Config::new();
        c.host("localhost")
            .hostaddr("127.0.0.1".parse().unwrap())
            .port(self.port)
            .user(name)
            .dbname("postgres")
            .password(fs::read(self.dir.join("pw")).unwrap());
        Session::connect(c, Some(&fs::read(self.dir.join("ca.crt")).unwrap()))
            .await
            .unwrap()
    }
    async fn stage(&self, name: &str) {
        fs::write(self.dir.join(name), b"").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while !self.dir.join(format!("{name}-done")).exists() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
#[ignore = "Run crates/postgres/tests/private_fixture.py with a disposable TLS fixture"]
async fn visible_keys_are_exact_and_relationship_or_authority_changes_retire_the_preview() {
    let f = Fixture::load();
    let key = [0x21; 32];
    let inspected = inspect(f.login("recipe_reader").await).await.unwrap();
    let (source, first) = sample(f.login("recipe_reader").await, &key, 6)
        .await
        .unwrap();
    assert!(source == inspected && source.role == "recipe_reader" && source.database == "postgres");
    assert!(
        first.more_customers
            && first.more_orders
            && first.customers.len() == 6
            && first.orders.len() == 12
    );
    let expected = fs::read(f.dir.join("expected.json")).unwrap();
    assert!(
        serde_json::to_value(&first).unwrap()
            == serde_json::from_slice::<serde_json::Value>(&expected).unwrap()
    );
    let (_, smaller) = sample(f.login("recipe_reader").await, &key, 3)
        .await
        .unwrap();
    assert!(smaller.customers.len() == 3 && smaller.orders.len() == 6 && smaller.more_orders);
    let (_, another) = sample(f.login("recipe_reader").await, &[0x42; 32], 6)
        .await
        .unwrap();
    assert!(
        first
            .customers
            .iter()
            .all(|c| another.customers.iter().all(|d| c.reference != d.reference))
    );
    let denied = inspect(f.login("recipe_partial").await)
        .await
        .err()
        .unwrap();
    assert_eq!(denied.sqlstate.as_deref(), Some("42501"));
    f.stage("change-data").await;
    let (same, latest) = sample(f.login("recipe_reader").await, &key, 6)
        .await
        .unwrap();
    assert!(source == same && first == latest);
    f.stage("change-policy").await;
    let (new, empty) = sample(f.login("recipe_reader").await, &key, 6)
        .await
        .unwrap();
    assert!(
        source != new
            && empty.customers.is_empty()
            && empty.orders.is_empty()
            && !empty.more_customers
            && !empty.more_orders
    );
    f.stage("drop-fk").await;
    assert!(inspect(f.login("recipe_reader").await).await.is_err());
}
