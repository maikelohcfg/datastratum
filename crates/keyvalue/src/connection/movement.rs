//! Binary-safe key images and atomic restore batches.
use super::{Endpoint, Identity, KeyConnection, Session};
use crate::{
    Error, IO_DEADLINE, KEY_BYTES, KeyScan,
    resp::{Header, Wire},
};
use datastratum_core::{MovementRowDisposition, MovementWriteMode};
use std::{collections::HashSet, sync::Arc};
use tokio::time::timeout;

const PAGE_IMAGE_BYTES: usize = 1024 * 1024;
// SET and RESTORE receive a whole key image, so a larger key is transferred as
// a singleton. The Lua script limits its retained originals to the same budget.
const KEY_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const PAGE_KEYS: usize = 256;
const MAX_ABSOLUTE_TTL: u64 = (1_u64 << 53) - 1;

#[derive(PartialEq, Eq)]
pub struct KeyImage {
    pub key: Vec<u8>,
    pub payload: KeyPayload,
    pub expires_at: Option<u64>,
}

#[derive(PartialEq, Eq)]
pub enum KeyPayload {
    String(Vec<u8>),
    Dump(Vec<u8>),
}

impl KeyPayload {
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::String(bytes) | Self::Dump(bytes) => bytes,
        }
    }

    fn tag(&self) -> &'static [u8] {
        match self {
            Self::String(_) => b"S",
            Self::Dump(_) => b"D",
        }
    }
}

#[derive(Debug)]
pub enum KeyMovementOutcome {
    Committed,
    Rejected(Error),
    Unknown(Error),
}

pub struct KeyMovement {
    endpoint: Arc<Endpoint>,
    identity: Identity,
}

pub struct KeyMovementReader(Wire);

const RESTORE_BATCH: &[u8] = br#"
local info, time = redis.pcall('INFO', 'memory'), redis.pcall('TIME')
if type(info) ~= 'string' or type(time) ~= 'table' or time.err then return {2} end
if not (info:find('\nmaxmemory:0\r\n', 1, true) or
        info:find('\nmaxmemory_policy:noeviction\r\n', 1, true)) then return {1} end
local now = tonumber(time[1]) * 1000 + math.floor(tonumber(time[2]) / 1000)
local mode, original_limit = ARGV[1], tonumber(ARGV[2])
local function args(native, ttl, image, key, replace)
  if native == 'S' then
    local write = {'SET', key, image, replace and 'XX' or 'NX'}
    if ttl ~= '0' then write[#write+1] = 'PXAT'; write[#write+1] = ttl end
    return 'GET', write
  end
  local write = {'RESTORE', key, ttl, image, 'ABSTTL'}
  if replace then write[#write+1] = 'REPLACE' end
  return 'DUMP', write
end
local dispositions, inputs, originals = {}, {}, {}
local original_bytes = 0
local function image_matches(key, read, ttl, image)
  local observed, expiry = redis.pcall(read, key), redis.pcall('PEXPIRETIME', key)
  return observed == image and expiry == (ttl == '0' and -1 or tonumber(ttl))
end
for i, key in ipairs(KEYS) do
  if not redis.acl_check_cmd('EXISTS', key) then return {2} end
  local exists = redis.call('EXISTS', key) ~= 0
  if exists and mode == 'append' then return {3} end
  if (exists and mode == 'insert') or (not exists and mode == 'update') then
    dispositions[i] = 3
  else
    local native, ttl, image = ARGV[3*i], ARGV[3*i+1], ARGV[3*i+2]
    local read, write = args(native, ttl, image, key, exists)
    if not (redis.acl_check_cmd('DEL', key) and redis.acl_check_cmd(read, key) and
      redis.acl_check_cmd('PEXPIRETIME', key) and redis.acl_check_cmd(unpack(write))) then return {2} end
    if ttl ~= '0' and tonumber(ttl) <= now then return {4} end
    dispositions[i] = exists and 2 or 1
    inputs[i] = {read, ttl, image, write}
    if exists then
      if not (redis.acl_check_cmd('TYPE', key) and redis.acl_check_cmd('MEMORY', 'USAGE', key)) then return {2} end
      local memory = redis.pcall('MEMORY', 'USAGE', key)
      if type(memory) ~= 'number' or memory > 4194304 then return {8} end
      local kind = redis.call('TYPE', key).ok
      if kind ~= 'string' and kind ~= 'hash' and kind ~= 'list' and kind ~= 'set' and
        kind ~= 'zset' and kind ~= 'stream' then return {9} end
      local old_native = kind == 'string' and 'S' or 'D'
      local old_read = old_native == 'S' and 'GET' or 'DUMP'
      if not redis.acl_check_cmd(old_read, key) then return {2} end
      local old_image, old_ttl = redis.pcall(old_read, key), redis.pcall('PEXPIRETIME', key)
      if type(old_image) ~= 'string' or type(old_ttl) ~= 'number' or
        old_ttl < -1 or old_ttl > 9007199254740991 then return {7} end
      old_ttl = old_ttl == -1 and '0' or string.format('%.0f', old_ttl)
      original_bytes = original_bytes + #key + #old_image
      if original_bytes > original_limit then return {8} end
      local _, restore = args(old_native, old_ttl, old_image, key, true)
      if not redis.acl_check_cmd(unpack(restore)) then return {2} end
      originals[i] = {old_read, old_ttl, old_image, restore}
    end
  end
end
local restored = {}
local function failure(result)
  local uncertain = false
  for _, i in ipairs(restored) do
    local original, key = originals[i], KEYS[i]
    if original then
      local read, ttl, image, write = unpack(original)
      local repaired = redis.pcall(unpack(write))
      if type(repaired) ~= 'table' or repaired.ok ~= 'OK' or
        not image_matches(key, read, ttl, image) then uncertain = true end
    elseif redis.pcall('DEL', key) ~= 1 then
      uncertain = true
    end
  end
  return uncertain and {5} or result
end
local function error_code(reply)
  return type(reply) == 'table' and type(reply.err) == 'string' and
    reply.err:match('^([A-Z][A-Z0-9_]*)') or 'ERR'
end
for i, key in ipairs(KEYS) do
  if inputs[i] then
    local read, ttl, image, write = unpack(inputs[i])
    local result = redis.pcall(unpack(write))
    if type(result) ~= 'table' or result.ok ~= 'OK' then return failure({6, error_code(result)}) end
    restored[#restored+1] = i
    if not image_matches(key, read, ttl, image) then return failure({7}) end
  end
end
return {0, dispositions}
"#;

impl KeyConnection {
    pub fn movement(&self) -> Result<KeyMovement, Error> {
        if self.is_ended()
            || self.identity.run_id.is_none()
            || self.identity.version.is_none()
            || self.identity.standalone != Some(true)
        {
            return Err(Error::MovementIdentity);
        }
        Ok(KeyMovement {
            endpoint: self.endpoint.clone(),
            identity: self.identity.clone(),
        })
    }
}

impl KeyMovement {
    pub fn run_id(&self) -> &str {
        self.identity
            .run_id
            .as_deref()
            .expect("verified server identity")
    }

    pub fn version(&self) -> &str {
        self.identity
            .version
            .as_deref()
            .expect("verified server version")
    }

    async fn open(&self) -> Result<Wire, Error> {
        let (wire, identity) = self.endpoint.open().await?;
        if identity != self.identity {
            return Err(Error::IdentityChanged);
        }
        Ok(wire)
    }

    pub async fn reader(&self) -> Result<KeyMovementReader, Error> {
        Ok(KeyMovementReader(self.open().await?))
    }

    pub async fn scan(&self) -> Result<KeyScan, Error> {
        Ok(KeyScan::new(self.open().await?, Session::default()))
    }

    pub async fn append(&self, rows: &[KeyImage]) -> Result<KeyMovementOutcome, Error> {
        self.write_keyed(rows, MovementWriteMode::Append)
            .await
            .map(|(outcome, _)| outcome)
    }

    pub async fn write_keyed(
        &self,
        rows: &[KeyImage],
        mode: MovementWriteMode,
    ) -> Result<(KeyMovementOutcome, Vec<MovementRowDisposition>), Error> {
        if rows.is_empty() || rows.len() > PAGE_KEYS {
            return Err(Error::MovementLimit);
        }
        let limit = if rows.len() == 1 {
            KEY_IMAGE_BYTES
        } else {
            PAGE_IMAGE_BYTES
        };
        let mut bytes = 0_usize;
        let mut keys = HashSet::with_capacity(rows.len());
        for row in rows {
            if row.key.len() > KEY_BYTES
                || matches!(&row.payload, KeyPayload::Dump(bytes) if bytes.len() < 11)
                || row
                    .expires_at
                    .is_some_and(|ttl| ttl == 0 || ttl > MAX_ABSOLUTE_TTL)
                || !keys.insert(row.key.as_slice())
            {
                return Err(Error::MovementLimit);
            }
            bytes = bytes
                .saturating_add(row.key.len())
                .saturating_add(row.payload.bytes().len());
            if bytes > limit {
                return Err(Error::MovementLimit);
            }
        }
        let mut wire = self.open().await?;
        // An evicting server can reclaim keys before it enters EVAL. Check on
        // this socket before dispatch and recheck inside the script as well.
        timeout(IO_DEADLINE, check_destination(&mut wire))
            .await
            .map_err(|_| Error::TimedOut)??;
        let count = rows.len().to_string();
        let original_limit = limit.to_string();
        let expiry = rows
            .iter()
            .map(|row| row.expires_at.unwrap_or(0).to_string())
            .collect::<Vec<_>>();
        let mut arguments = vec![b"EVAL".as_slice(), RESTORE_BATCH, count.as_bytes()];
        arguments.extend(rows.iter().map(|row| row.key.as_slice()));
        arguments.push(match mode {
            MovementWriteMode::Append => b"append",
            MovementWriteMode::InsertMissing => b"insert",
            MovementWriteMode::Upsert => b"upsert",
            MovementWriteMode::UpdateOnly => b"update",
        });
        arguments.push(original_limit.as_bytes());
        for (row, expiry) in rows.iter().zip(&expiry) {
            arguments.extend([row.payload.tag(), expiry.as_bytes(), row.payload.bytes()]);
        }
        // Once dispatch begins, socket loss cannot prove the script was skipped.
        let response = timeout(IO_DEADLINE, async {
            let length = match wire.reply("EVAL", &arguments).await? {
                Header::Array(length @ (1 | 2)) => length,
                _ => return Err(Error::Protocol),
            };
            let Header::Integer(result) = wire.header().await? else {
                return Err(Error::Protocol);
            };
            if result == 0 && length == 2 {
                if !matches!(wire.header().await?, Header::Array(count) if count == rows.len() as u64) {
                    return Err(Error::Protocol);
                }
                let mut dispositions = Vec::with_capacity(rows.len());
                for _ in rows {
                    dispositions.push(match wire.header().await? {
                        Header::Integer(1) => MovementRowDisposition::Inserted,
                        Header::Integer(2) => MovementRowDisposition::Updated,
                        Header::Integer(3) => MovementRowDisposition::Skipped,
                        _ => return Err(Error::Protocol),
                    });
                }
                return Ok((KeyMovementOutcome::Committed, dispositions));
            }
            let code = if length == 2 {
                let Header::Bulk(size) = wire.header().await? else {
                    return Err(Error::Protocol);
                };
                let value = wire.body(size, 32).await?;
                if value.is_empty()
                    || !value.iter().all(|byte| {
                        byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_'
                    })
                {
                    return Err(Error::Protocol);
                }
                Some(String::from_utf8(value).map_err(|_| Error::Protocol)?)
            } else {
                None
            };
            let outcome = match (result, code) {
                (1, None) => KeyMovementOutcome::Rejected(Error::MovementEviction),
                (2, None) => KeyMovementOutcome::Rejected(Error::MovementPermission),
                (3, None) => KeyMovementOutcome::Rejected(Error::MovementExists),
                (4, None) => KeyMovementOutcome::Rejected(Error::MovementExpired),
                (5, None) => KeyMovementOutcome::Unknown(Error::MovementRollback),
                (6, Some(code)) => KeyMovementOutcome::Rejected(Error::MovementRestore(code)),
                (7, None) => KeyMovementOutcome::Rejected(Error::MovementRoundTrip),
                (8, None) => KeyMovementOutcome::Rejected(Error::MovementLimit),
                (9, None) => KeyMovementOutcome::Rejected(Error::MovementType),
                _ => return Err(Error::Protocol),
            };
            Ok((outcome, Vec::new()))
        })
        .await;
        Ok(match response {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(error))
                if matches!(&error, Error::Server { code, .. }
                if matches!(code.as_str(), "NOPERM" | "OOM" | "READONLY" | "NOAUTH")) =>
            {
                (KeyMovementOutcome::Rejected(error), Vec::new())
            }
            Ok(Err(error)) => (KeyMovementOutcome::Unknown(error), Vec::new()),
            Err(_) => (KeyMovementOutcome::Unknown(Error::TimedOut), Vec::new()),
        })
    }
}

async fn check_destination(wire: &mut Wire) -> Result<(), Error> {
    let Header::Bulk(size) = wire.reply("INFO", &[b"INFO", b"memory"]).await? else {
        return Err(Error::Protocol);
    };
    let info = wire.body(size, 64 * 1024).await?;
    if info.split(|byte| *byte == b'\n').any(|line| {
        matches!(
            line.strip_suffix(b"\r").unwrap_or(line),
            b"maxmemory:0" | b"maxmemory_policy:noeviction"
        )
    }) {
        Ok(())
    } else {
        Err(Error::MovementEviction)
    }
}

impl KeyMovementReader {
    pub async fn count(&mut self) -> Result<u64, Error> {
        timeout(IO_DEADLINE, async {
            match self.0.reply("DBSIZE", &[b"DBSIZE"]).await? {
                Header::Integer(count) if count >= 0 => Ok(count as u64),
                _ => Err(Error::Protocol),
            }
        })
        .await
        .map_err(|_| Error::TimedOut)?
    }

    pub async fn image(&mut self, key: &[u8]) -> Result<Option<KeyImage>, Error> {
        if key.len() > KEY_BYTES {
            return Err(Error::MovementLimit);
        }
        timeout(IO_DEADLINE, read_image(&mut self.0, key))
            .await
            .map_err(|_| Error::TimedOut)?
    }
}

// TYPE, GET, DUMP and PEXPIRETIME all observe one native transaction. Reading a
// relative TTL separately would shift deadlines and could bind another value.
async fn read_image(wire: &mut Wire, key: &[u8]) -> Result<Option<KeyImage>, Error> {
    wire.send(&[b"MULTI"]).await?;
    wire.send(&[b"TYPE", key]).await?;
    wire.send(&[b"GET", key]).await?;
    wire.send(&[b"DUMP", key]).await?;
    wire.send(&[b"PEXPIRETIME", key]).await?;
    wire.send(&[b"EXEC"]).await?;
    let first = image_reply(wire, "MULTI").await?;
    if !matches!(first, Header::Text(value) if value == b"OK") {
        return Err(Error::Protocol);
    }
    for command in ["TYPE", "GET", "DUMP", "PEXPIRETIME"] {
        if !matches!(image_reply(wire, command).await?, Header::Text(value) if value == b"QUEUED") {
            return Err(Error::Protocol);
        }
    }
    if !matches!(image_reply(wire, "EXEC").await?, Header::Array(4)) {
        return Err(Error::Protocol);
    }
    let Header::Text(kind) = image_reply(wire, "TYPE").await? else {
        return Err(Error::Protocol);
    };
    let size = KEY_IMAGE_BYTES - key.len();
    let string = match image_reply(wire, "GET").await {
        Ok(Header::NullBulk) => None,
        Ok(Header::Bulk(length)) if length > size as u64 => return Err(Error::MovementLimit),
        Ok(Header::Bulk(length)) if kind == b"string" => Some(wire.body(length, size).await?),
        Err(Error::Server { code, .. }) if code == "WRONGTYPE" && kind != b"string" => None,
        Err(error) => return Err(error),
        _ => return Err(Error::Protocol),
    };
    let dump = match image_reply(wire, "DUMP").await? {
        Header::NullBulk => None,
        Header::Bulk(length) if kind == b"string" && length <= (KEY_IMAGE_BYTES + 1024) as u64 => {
            wire.discard_body(length as usize).await?;
            None
        }
        Header::Bulk(length) if length > size as u64 => return Err(Error::MovementLimit),
        Header::Bulk(length) if length >= 11 => Some(wire.body(length, size).await?),
        _ => return Err(Error::Protocol),
    };
    let Header::Integer(expires) = image_reply(wire, "PEXPIRETIME").await? else {
        return Err(Error::Protocol);
    };
    let payload = match kind.as_slice() {
        b"none" if string.is_none() && dump.is_none() && expires == -2 => return Ok(None),
        b"string" => string.map(KeyPayload::String),
        b"hash" | b"list" | b"set" | b"zset" | b"stream" => dump.map(KeyPayload::Dump),
        _ => return Err(Error::MovementType),
    }
    .ok_or(Error::MovementChanged)?;
    let expires_at = match expires {
        -1 => None,
        1.. => Some(expires as u64),
        _ => return Err(Error::MovementChanged),
    };
    Ok(Some(KeyImage {
        key: key.to_vec(),
        payload,
        expires_at,
    }))
}

async fn image_reply(wire: &mut Wire, command: &'static str) -> Result<Header, Error> {
    match wire.header().await? {
        Header::Failure(code) => Err(Error::Server { command, code }),
        value => Ok(value),
    }
}

#[cfg(all(test, feature = "fixtures"))]
mod tests {
    use super::*;
    use crate::{KeyEngine, connection::edit::expect};
    use datastratum_core::KeyScanEnd;
    use std::time::{SystemTime, UNIX_EPOCH};

    async fn fixture(engine: KeyEngine, port: u16, database: u32) -> KeyMovement {
        KeyConnection::connect_saved(
            engine,
            "127.0.0.1".into(),
            port,
            None,
            database,
            false,
            None,
            None,
        )
        .await
        .unwrap()
        .movement()
        .unwrap()
    }

    async fn seed(source: &KeyMovement, key: &[u8], value: &[u8], expires: Option<u64>) {
        let mut wire = source.open().await.unwrap();
        expect(&mut wire, "SET", &[b"SET", key, value], b"OK")
            .await
            .unwrap();
        if let Some(expires) = expires {
            let expiry = expires.to_string();
            assert!(matches!(
                wire.reply("PEXPIREAT", &[b"PEXPIREAT", key, expiry.as_bytes()])
                    .await
                    .unwrap(),
                Header::Integer(1)
            ));
        }
    }

    async fn transfer(source: &KeyMovement, destination: &KeyMovement, local: &KeyMovement) {
        assert_eq!(source.reader().await.unwrap().count().await.unwrap(), 0);
        assert_eq!(
            destination.reader().await.unwrap().count().await.unwrap(),
            0
        );
        let deadline = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64)
            + 120_000;
        seed(source, b"", b"", None).await;
        seed(
            source,
            b"bin\x00\xff",
            b"bytes\x00\xe2\x80\x94\xff",
            Some(deadline),
        )
        .await;
        for i in 0..279 {
            seed(source, &i.to_string().into_bytes(), b"scan", None).await;
        }
        let mut scan = source.scan().await.unwrap();
        let mut seen = HashSet::new();
        loop {
            let batch = scan.next().await.unwrap();
            seen.extend(batch.keys);
            if batch.end == KeyScanEnd::Complete {
                break;
            }
            assert_eq!(batch.end, KeyScanEnd::More);
        }
        assert_eq!(seen.len(), 281);
        assert!(seen.contains(b"".as_slice()));
        assert!(seen.contains(b"bin\x00\xff".as_slice()));

        let mut reader = source.reader().await.unwrap();
        let mut images = vec![
            reader.image(b"").await.unwrap().unwrap(),
            reader.image(b"bin\x00\xff").await.unwrap().unwrap(),
        ];
        for key in seen
            .iter()
            .filter(|key| !key.is_empty() && key.as_slice() != b"bin\x00\xff")
        {
            images.push(reader.image(key).await.unwrap().unwrap());
        }
        assert_eq!(images[1].expires_at, Some(deadline));
        for page in images.chunks(PAGE_KEYS) {
            match destination.append(page).await.unwrap() {
                KeyMovementOutcome::Committed => (),
                KeyMovementOutcome::Rejected(error) | KeyMovementOutcome::Unknown(error) => {
                    panic!("Fixture could not restore native images: {error}")
                }
            }
        }
        let mut observed = destination.reader().await.unwrap();
        for image in &images {
            assert!(observed.image(&image.key).await.unwrap().as_ref() == Some(image));
        }

        let mut new_key = KeyImage {
            key: b"would-be-new".to_vec(),
            payload: KeyPayload::String(images[0].payload.bytes().to_vec()),
            expires_at: None,
        };
        let duplicate = KeyImage {
            key: images[0].key.clone(),
            payload: KeyPayload::String(images[1].payload.bytes().to_vec()),
            expires_at: None,
        };
        assert!(matches!(
            destination.append(&[duplicate, new_key]).await.unwrap(),
            KeyMovementOutcome::Rejected(Error::MovementExists)
        ));
        assert!(observed.image(b"would-be-new").await.unwrap().is_none());
        assert!(observed.image(b"").await.unwrap().as_ref() == Some(&images[0]));

        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{InsertMissing, UpdateOnly, Upsert};
        let update = KeyImage {
            key: images[1].key.clone(),
            payload: KeyPayload::String(b"reviewed update".to_vec()),
            expires_at: images[1].expires_at,
        };
        let addition = KeyImage {
            key: b"reviewed addition".to_vec(),
            payload: KeyPayload::String(b"new value".to_vec()),
            expires_at: None,
        };
        let keyed = [update, addition];
        let (outcome, dispositions) = destination.write_keyed(&keyed, UpdateOnly).await.unwrap();
        assert!(matches!(outcome, KeyMovementOutcome::Committed));
        assert_eq!(dispositions, [Updated, Skipped]);
        assert!(observed.image(&keyed[0].key).await.unwrap().as_ref() == Some(&keyed[0]));
        assert!(observed.image(&keyed[1].key).await.unwrap().is_none());
        let (outcome, dispositions) = destination
            .write_keyed(&keyed, InsertMissing)
            .await
            .unwrap();
        assert!(matches!(outcome, KeyMovementOutcome::Committed));
        assert_eq!(dispositions, [Skipped, Inserted]);
        assert!(observed.image(&keyed[1].key).await.unwrap().as_ref() == Some(&keyed[1]));
        let (_, dispositions) = destination
            .write_keyed(&keyed, InsertMissing)
            .await
            .unwrap();
        assert_eq!(dispositions, [Skipped, Skipped]);
        let (outcome, dispositions) = destination.write_keyed(&keyed, Upsert).await.unwrap();
        assert!(matches!(outcome, KeyMovementOutcome::Committed));
        assert_eq!(dispositions, [Updated, Updated]);
        let mut cleanup = destination.open().await.unwrap();
        assert!(matches!(
            cleanup
                .reply("DEL", &[b"DEL", &keyed[1].key])
                .await
                .unwrap(),
            Header::Integer(1)
        ));
        assert!(matches!(
            destination
                .write_keyed(std::slice::from_ref(&images[1]), Upsert)
                .await
                .unwrap(),
            (KeyMovementOutcome::Committed, _)
        ));

        let overwrite = KeyImage {
            key: images[0].key.clone(),
            payload: KeyPayload::String(b"must roll back".to_vec()),
            expires_at: Some(deadline),
        };
        let corrupt = KeyImage {
            key: b"incompatible".to_vec(),
            payload: KeyPayload::Dump(vec![b'x'; 13]),
            expires_at: None,
        };
        assert!(matches!(
            destination
                .write_keyed(&[overwrite, corrupt], Upsert)
                .await
                .unwrap(),
            (KeyMovementOutcome::Rejected(Error::MovementRestore(_)), _)
        ));
        assert!(observed.image(b"").await.unwrap().as_ref() == Some(&images[0]));

        new_key = KeyImage {
            key: b"valid".to_vec(),
            payload: KeyPayload::String(images[0].payload.bytes().to_vec()),
            expires_at: None,
        };
        let corrupt = KeyImage {
            key: b"corrupt".to_vec(),
            payload: KeyPayload::Dump(vec![b'x'; 13]),
            expires_at: None,
        };
        let outcome = destination.append(&[new_key, corrupt]).await.unwrap();
        assert!(
            matches!(
                outcome,
                KeyMovementOutcome::Rejected(Error::MovementRestore(_))
            ),
            "Unexpected corrupt image outcome: {outcome:?}"
        );
        assert_eq!(observed.count().await.unwrap(), 281);

        let expired = KeyImage {
            key: b"expired".to_vec(),
            payload: KeyPayload::String(images[0].payload.bytes().to_vec()),
            expires_at: Some(1),
        };
        assert!(matches!(
            destination.append(&[expired]).await.unwrap(),
            KeyMovementOutcome::Rejected(Error::MovementExpired)
        ));
        assert!(observed.image(b"expired").await.unwrap().is_none());

        let mut destination_admin = destination.open().await.unwrap();
        expect(
            &mut destination_admin,
            "CONFIG",
            &[b"CONFIG", b"SET", b"maxmemory", b"536870912"],
            b"OK",
        )
        .await
        .unwrap();
        expect(
            &mut destination_admin,
            "CONFIG",
            &[b"CONFIG", b"SET", b"maxmemory-policy", b"allkeys-lru"],
            b"OK",
        )
        .await
        .unwrap();
        let guarded = KeyImage {
            key: b"eviction-guard".to_vec(),
            payload: KeyPayload::String(b"guard".to_vec()),
            expires_at: None,
        };
        assert!(matches!(
            destination.append(&[guarded]).await,
            Err(Error::MovementEviction)
        ));
        assert!(observed.image(b"eviction-guard").await.unwrap().is_none());
        expect(
            &mut destination_admin,
            "CONFIG",
            &[b"CONFIG", b"SET", b"maxmemory-policy", b"noeviction"],
            b"OK",
        )
        .await
        .unwrap();
        expect(
            &mut destination_admin,
            "CONFIG",
            &[b"CONFIG", b"SET", b"maxmemory", b"0"],
            b"OK",
        )
        .await
        .unwrap();

        seed(source, b"bin\x00\xff", b"changed", Some(deadline)).await;
        let changed = reader.image(b"bin\x00\xff").await.unwrap().unwrap();
        assert!(changed.payload != images[1].payload);
        assert!(observed.image(b"bin\x00\xff").await.unwrap().as_ref() == Some(&images[1]));
        seed(source, b"already-expired", b"value", Some(1)).await;
        assert!(reader.image(b"already-expired").await.unwrap().is_none());

        let mut source_wire = source.open().await.unwrap();
        assert!(matches!(
            source_wire
                .reply("HSET", &[b"HSET", b"hash", b"bin\x00", b"\xff"])
                .await
                .unwrap(),
            Header::Integer(1)
        ));
        let hash = reader.image(b"hash").await.unwrap().unwrap();
        assert!(matches!(&hash.payload, KeyPayload::Dump(_)));
        assert!(matches!(
            local.append(std::slice::from_ref(&hash)).await.unwrap(),
            KeyMovementOutcome::Committed
        ));
        assert!(
            local
                .reader()
                .await
                .unwrap()
                .image(b"hash")
                .await
                .unwrap()
                .as_ref()
                == Some(&hash)
        );
        let overwrite_hash = KeyImage {
            key: hash.key.clone(),
            payload: KeyPayload::String(b"replace the complete native value".to_vec()),
            expires_at: Some(deadline),
        };
        let corrupt = KeyImage {
            key: b"cannot-restore".to_vec(),
            payload: KeyPayload::Dump(vec![b'x'; 13]),
            expires_at: None,
        };
        assert!(matches!(
            local
                .write_keyed(&[overwrite_hash, corrupt], Upsert)
                .await
                .unwrap(),
            (KeyMovementOutcome::Rejected(Error::MovementRestore(_)), _)
        ));
        assert!(
            local
                .reader()
                .await
                .unwrap()
                .image(b"hash")
                .await
                .unwrap()
                .as_ref()
                == Some(&hash)
        );
        assert!(matches!(
            destination.append(&[hash]).await.unwrap(),
            KeyMovementOutcome::Rejected(Error::MovementRestore(_) | Error::MovementRoundTrip)
        ));
        assert!(observed.image(b"hash").await.unwrap().is_none());
        large_transfer(source, destination, local, deadline).await;
    }

    async fn large_transfer(
        source: &KeyMovement,
        destination: &KeyMovement,
        local: &KeyMovement,
        deadline: u64,
    ) {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{InsertMissing, Upsert};

        // Use nonrepeating binary data so the native hash dump also exceeds 1 MiB.
        let mut state = 0x73a4292d_u32;
        let bytes: Vec<_> = (0..PAGE_IMAGE_BYTES)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        let key = b"large\0\xff";
        seed(source, key, &bytes, Some(deadline)).await;
        let mut reader = source.reader().await.unwrap();
        let image = reader.image(key).await.unwrap().unwrap();
        assert!(matches!(&image.payload, KeyPayload::String(value) if *value == bytes));
        assert_eq!(image.expires_at, Some(deadline));
        let (outcome, dispositions) = destination
            .write_keyed(std::slice::from_ref(&image), InsertMissing)
            .await
            .unwrap();
        assert!(matches!(outcome, KeyMovementOutcome::Committed));
        assert_eq!(dispositions, [Inserted]);
        let mut observed = destination.reader().await.unwrap();
        assert!(observed.image(key).await.unwrap().as_ref() == Some(&image));

        let mut edited = bytes;
        edited[0] ^= 0xff;
        let edited_deadline = deadline + 1000;
        seed(destination, key, &edited, Some(edited_deadline)).await;
        let (outcome, dispositions) = destination
            .write_keyed(std::slice::from_ref(&image), InsertMissing)
            .await
            .unwrap();
        assert!(matches!(outcome, KeyMovementOutcome::Committed));
        assert_eq!(dispositions, [Skipped]);
        let unchanged = observed.image(key).await.unwrap().unwrap();
        assert!(matches!(unchanged.payload, KeyPayload::String(value) if value == edited));
        assert_eq!(unchanged.expires_at, Some(edited_deadline));

        let (outcome, dispositions) = destination
            .write_keyed(std::slice::from_ref(&image), Upsert)
            .await
            .unwrap();
        assert!(matches!(outcome, KeyMovementOutcome::Committed));
        assert_eq!(dispositions, [Updated]);
        assert!(observed.image(key).await.unwrap().as_ref() == Some(&image));
        let small = KeyImage {
            key: b"small".to_vec(),
            payload: KeyPayload::String(vec![]),
            expires_at: None,
        };
        assert!(matches!(
            destination
                .write_keyed(&[image, small], InsertMissing)
                .await,
            Err(Error::MovementLimit)
        ));
        assert!(observed.image(b"small").await.unwrap().is_none());

        let hash_key = b"large_hash";
        let mut source_wire = source.open().await.unwrap();
        assert!(matches!(
            source_wire
                .reply("HSET", &[b"HSET", hash_key, b"bin\0", &edited])
                .await
                .unwrap(),
            Header::Integer(1)
        ));
        let expiry = deadline.to_string();
        assert!(matches!(
            source_wire
                .reply("PEXPIREAT", &[b"PEXPIREAT", hash_key, expiry.as_bytes()])
                .await
                .unwrap(),
            Header::Integer(1)
        ));
        let hash = reader.image(hash_key).await.unwrap().unwrap();
        assert!(matches!(&hash.payload, KeyPayload::Dump(bytes) if bytes.len() > PAGE_IMAGE_BYTES));
        assert_eq!(hash.expires_at, Some(deadline));
        assert!(matches!(
            local.append(std::slice::from_ref(&hash)).await.unwrap(),
            KeyMovementOutcome::Committed
        ));
        assert!(
            local
                .reader()
                .await
                .unwrap()
                .image(hash_key)
                .await
                .unwrap()
                .as_ref()
                == Some(&hash)
        );

        let oversized = KeyImage {
            key: b"oversized".to_vec(),
            payload: KeyPayload::String(vec![0xff; KEY_IMAGE_BYTES]),
            expires_at: None,
        };
        seed(source, &oversized.key, oversized.payload.bytes(), None).await;
        assert!(matches!(
            reader.image(&oversized.key).await,
            Err(Error::MovementLimit)
        ));
        assert!(matches!(
            destination.append(&[oversized]).await,
            Err(Error::MovementLimit)
        ));
    }

    #[tokio::test]
    #[ignore = "requires empty dedicated loopback Redis and Valkey fixture databases"]
    async fn cross_engine_movement_preserves_exact_images_and_rejects_conflicts() {
        let redis = std::env::var("DS_MOVEMENT_REDIS_PORT")
            .unwrap()
            .parse()
            .unwrap();
        let valkey = std::env::var("DS_MOVEMENT_VALKEY_PORT")
            .unwrap()
            .parse()
            .unwrap();
        for (source_engine, source_port, destination_engine, destination_port) in [
            (KeyEngine::Redis, redis, KeyEngine::Valkey, valkey),
            (KeyEngine::Valkey, valkey, KeyEngine::Redis, redis),
        ] {
            let source = fixture(source_engine, source_port, 12).await;
            let destination = fixture(destination_engine, destination_port, 13).await;
            let local = fixture(source_engine, source_port, 14).await;
            transfer(&source, &destination, &local).await;
        }
    }
}
