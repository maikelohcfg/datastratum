//! Development-only conformance against the generated loopback fixtures.
//! Each write uses fresh object/key identity in the probe namespace.

use datastratum_core::{Document, KeyExpiry, KeyMetadata};
use mongodb::{
    Client,
    bson::{self, Binary, Bson, DateTime, Decimal128, doc, oid::ObjectId, spec::BinarySubtype},
    options::{ClientOptions, Credential},
};
use std::{collections::HashMap, error::Error, fs, path::Path, time::Duration};

type ProbeResult<T> = Result<T, Box<dyn Error>>;

struct Fixtures {
    directory: std::path::PathBuf,
    settings: HashMap<String, String>,
}

impl Fixtures {
    fn open() -> ProbeResult<Self> {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/.local");
        let config = fs::read_to_string(directory.join("compose.env"))?;
        let settings = config
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect::<HashMap<_, _>>();
        if !settings
            .get("DS_PROJECT")
            .is_some_and(|p| p.starts_with("datastratum-fixtures-"))
        {
            return Err("expected a DataStratum fixture project".into());
        }
        Ok(Self {
            directory,
            settings,
        })
    }

    fn port(&self, name: &str) -> ProbeResult<u16> {
        Ok(self
            .settings
            .get(&format!("DS_{}_PORT", name.to_uppercase()))
            .ok_or("fixture port missing")?
            .parse()?)
    }

    fn password(&self, service: &str) -> ProbeResult<String> {
        Ok(
            fs::read_to_string(self.directory.join(format!("{service}-owner")))?
                .trim_end()
                .to_owned(),
        )
    }
}

async fn mongo(fixtures: &Fixtures) -> ProbeResult<()> {
    let mut options = ClientOptions::parse(format!(
        "mongodb://127.0.0.1:{}/?directConnection=true",
        fixtures.port("mongo")?
    ))
    .await?;
    options.server_selection_timeout = Some(Duration::from_secs(6));
    options.credential = Some(
        Credential::builder()
            .username("ds_fixture".to_owned())
            .password(fixtures.password("mongo")?)
            .source("admin".to_owned())
            .build(),
    );
    let client = Client::with_options(options)?;
    let collection = client
        .database("datastratum_fixture")
        .collection::<bson::Document>("contract_probe");
    let id = ObjectId::new();
    let original = doc! {
        "_id": id, "amount": "12345678901234567890.000010".parse::<Decimal128>()?,
        "big": i64::MAX, "when": DateTime::from_millis(-1001),
        "payload": Binary { subtype: BinarySubtype::UserDefined(128), bytes: vec![0, 255, 1] }
    };
    collection
        .insert_one(&original)
        .await
        .map_err(|_| "MongoDB fixture insert failed")?;
    let observed = collection
        .clone_with_type::<bson::RawDocumentBuf>()
        .find_one(doc! {"_id": id})
        .max_time(Duration::from_secs(5))
        .await;
    let removed = collection
        .delete_one(doc! {"_id": id})
        .await
        .map_err(|_| "MongoDB fixture cleanup failed")?;
    let observed = observed
        .map_err(|_| "MongoDB fixture read failed")?
        .ok_or("document missing")?;
    let parsed: bson::Document = bson::from_slice(observed.as_bytes())?;
    if removed.deleted_count != 1 || original != parsed {
        return Err("unexpected BSON round trip".into());
    }
    let wire = Document {
        bson: observed.as_bytes().to_vec(),
        canonical_extended_json: Bson::Document(parsed).into_canonical_extjson().to_string(),
    };
    let wire: Document = serde_json::from_slice(&serde_json::to_vec(&wire)?)?;
    if bson::from_slice::<bson::Document>(&wire.bson)? != original {
        return Err("BSON bytes changed across the wire".into());
    }
    let decoded: serde_json::Value = serde_json::from_str(&wire.canonical_extended_json)?;
    if Bson::try_from(decoded)? != Bson::Document(original) {
        return Err("canonical Extended JSON changed a native fixture type".into());
    }
    println!("MongoDB verified ObjectId, Decimal128, signed int64, BSON date and binary subtype.");
    Ok(())
}

fn key_store(fixtures: &Fixtures, service: &str) -> ProbeResult<()> {
    let mut endpoint = url::Url::parse(&format!("redis://127.0.0.1:{}/", fixtures.port(service)?))?;
    endpoint
        .set_password(Some(&fixtures.password(service)?))
        .map_err(|()| "invalid fixture credential")?;
    let client = redis::Client::open(endpoint.as_str()).map_err(|_| "invalid fixture address")?;
    let mut conn = client
        .get_connection_with_timeout(Duration::from_secs(6))
        .map_err(|_| "key-value fixture connection failed")?;
    conn.set_read_timeout(Some(Duration::from_secs(6)))?;
    conn.set_write_timeout(Some(Duration::from_secs(6)))?;
    let mut key = format!("ds:probe:{}", ObjectId::new().to_hex()).into_bytes();
    key.extend_from_slice(&[0, 255]);
    let field = [255_u8, 0];
    let value = [0_u8, 254, 42];
    redis::pipe()
        .atomic()
        .cmd("HSET")
        .arg(&key)
        .arg(&field[..])
        .arg(&value[..])
        .ignore()
        .cmd("PEXPIRE")
        .arg(&key)
        .arg(60000)
        .ignore()
        .query::<()>(&mut conn)?;
    let (native_type, ttl, retrieved): (String, i64, Vec<u8>) = redis::pipe()
        .cmd("TYPE")
        .arg(&key)
        .cmd("PTTL")
        .arg(&key)
        .cmd("HGET")
        .arg(&key)
        .arg(&field[..])
        .query(&mut conn)?;
    let deleted: i64 = redis::cmd("DEL").arg(&key).query(&mut conn)?;
    if native_type != "hash" || !(1..=60000).contains(&ttl) || retrieved != value || deleted != 1 {
        return Err("key type, TTL or binary field value differed".into());
    }
    let record = KeyMetadata {
        key,
        native_type,
        expiry: KeyExpiry::ExpiresIn(ttl.to_string()),
    };
    let decoded: KeyMetadata = serde_json::from_slice(&serde_json::to_vec(&record)?)?;
    if record != decoded {
        return Err("key metadata wire conversion differed".into());
    }
    println!("{service} verified native hash, binary key/field/value, and millisecond TTL.");
    Ok(())
}

#[tokio::main]
async fn main() -> ProbeResult<()> {
    let services: Vec<_> = std::env::args().skip(1).collect();
    if services.is_empty()
        || services
            .iter()
            .any(|s| !matches!(s.as_str(), "mongo" | "redis" | "valkey"))
    {
        return Err("usage: datastratum-engine-probes <mongo|redis|valkey> ...".into());
    }
    let fixtures = Fixtures::open()?;
    for service in services {
        if service == "mongo" {
            mongo(&fixtures).await?;
        } else {
            key_store(&fixtures, &service)?;
        }
    }
    Ok(())
}
