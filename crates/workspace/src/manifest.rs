use super::{ConnectionRef, Error, MANIFEST, MAX_CONNECTIONS, MAX_QUERIES, QueryRef, Result};
use caseless::canonical_caseless_match_str;
use serde::{
    Deserialize, Deserializer,
    de::{DeserializeOwned, IgnoredAny, SeqAccess, Visitor},
};
use std::{fmt, marker::PhantomData};

#[derive(Deserialize)]
struct Version {
    version: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestV1 {
    version: u64,
    name: String,
    #[serde(default)]
    connections: Bounded<String, MAX_CONNECTIONS>,
    #[serde(default)]
    queries: Bounded<SavedQuery, MAX_QUERIES>,
    #[serde(default)]
    jobs: Bounded<String, 32>,
    #[serde(default)]
    models: Bounded<String, 64>,
    #[serde(default)]
    schemas: Bounded<String, 64>,
    #[serde(default)]
    migrations: Bounded<String, 64>,
    #[serde(default)]
    charts: Bounded<String, 64>,
    #[serde(default)]
    documents: Bounded<String, 64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedQuery {
    path: String,
    connection: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RefV1 {
    version: u64,
    id: String,
    driver: String,
    environment: String,
}
pub(super) struct Manifest {
    pub name: String,
    pub connections: Vec<String>,
    pub queries: Vec<QueryRef>,
    pub jobs: Vec<String>,
    pub artifacts: Vec<super::Artifact>,
}

enum Bounded<T, const N: usize> {
    Items(Vec<T>),
    TooMany,
}
impl<T, const N: usize> Default for Bounded<T, N> {
    fn default() -> Self {
        Self::Items(Vec::new())
    }
}
impl<T, const N: usize> Bounded<T, N> {
    fn items(self) -> Result<Vec<T>> {
        match self {
            Self::Items(items) => Ok(items),
            Self::TooMany => Err(Error::Limit),
        }
    }
}
struct BoundedVisitor<T, const N: usize>(PhantomData<T>);
impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for BoundedVisitor<T, N> {
    type Value = Bounded<T, N>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "a list of at most {N} records")
    }
    fn visit_seq<S: SeqAccess<'de>>(
        self,
        mut seq: S,
    ) -> std::result::Result<Self::Value, S::Error> {
        let mut items = Vec::new();
        while items.len() < N {
            match seq.next_element()? {
                Some(item) => items.push(item),
                None => return Ok(Bounded::Items(items)),
            }
        }
        if seq.next_element::<IgnoredAny>()?.is_some() {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            return Ok(Bounded::TooMany);
        }
        Ok(Bounded::Items(items))
    }
}
impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for Bounded<T, N> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_seq(BoundedVisitor::<T, N>(PhantomData))
    }
}
pub(super) fn decode<T: DeserializeOwned>(body: &str) -> Result<T> {
    let version: Version = serde_yaml::from_str(body).map_err(|_| Error::Invalid)?;
    if version.version != 1 {
        return Err(Error::Incompatible(version.version));
    }
    serde_yaml::from_str(body).map_err(|_| Error::Invalid)
}
pub(super) fn label(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}
pub(super) fn identifier(value: &str) -> bool {
    !value.trim().is_empty()
        && value.trim() == value
        && value.len() <= 128
        && !value.chars().any(char::is_control)
}

fn safe_path(path: &str) -> Result<()> {
    if path.is_empty() || path.len() > 512 || path.split('/').count() > 8 {
        return Err(Error::Unsafe);
    }
    for part in path.split('/') {
        let stem = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        let reserved = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|p| {
            stem.strip_prefix(p).is_some_and(|tail| {
                matches!(
                    tail,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
        if part.is_empty()
            || part.len() > 255
            || part == "."
            || part == ".."
            || part.eq_ignore_ascii_case(".git")
            || part.ends_with([' ', '.'])
            || reserved
            || part.chars().any(|c| {
                c.is_control() || matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
            })
        {
            return Err(Error::Unsafe);
        }
    }
    Ok(())
}
pub(super) fn manifest(body: &str) -> Result<Manifest> {
    let m = decode::<ManifestV1>(body)?;
    if m.version != 1 || !label(&m.name) {
        return Err(Error::Invalid);
    }
    let connections = m.connections.items()?;
    let queries = m.queries.items()?;
    let mut names = vec![MANIFEST];
    fn add<'a>(names: &mut Vec<&'a str>, name: &'a str, extension: bool) -> Result<()> {
        safe_path(name)?;
        if !extension
            || names
                .iter()
                .any(|prior| canonical_caseless_match_str(prior, name))
        {
            return Err(Error::Invalid);
        }
        names.push(name);
        Ok(())
    }
    // Validate every path before any referenced file is opened.
    for path in &connections {
        add(
            &mut names,
            path,
            path.ends_with(".yaml") || path.ends_with(".yml"),
        )?;
    }
    for q in &queries {
        add(&mut names, &q.path, q.path.ends_with(".sql"))?;
        if !identifier(&q.connection) {
            return Err(Error::Invalid);
        }
    }
    let jobs = m.jobs.items()?;
    for path in &jobs {
        add(
            &mut names,
            path,
            path.ends_with(".yaml") || path.ends_with(".yml"),
        )?;
    }
    let groups = [
        (m.models.items()?, "model", ".json"),
        (m.schemas.items()?, "snapshot", ".json"),
        (m.migrations.items()?, "migration", ".sql"),
        (m.charts.items()?, "chart", ".json"),
        (m.documents.items()?, "document", ".md"),
    ];
    if groups
        .iter()
        .map(|(paths, _, _)| paths.len())
        .sum::<usize>()
        > 64
    {
        return Err(Error::Limit);
    }
    let mut artifacts = Vec::new();
    for (paths, kind, extension) in &groups {
        for path in paths {
            add(&mut names, path, path.ends_with(extension))?;
            artifacts.push(super::Artifact {
                path: path.clone(),
                kind,
            });
        }
    }
    Ok(Manifest {
        name: m.name,
        jobs,
        artifacts,
        connections,
        queries: queries
            .into_iter()
            .map(|q| QueryRef {
                path: q.path,
                connection: q.connection,
            })
            .collect(),
    })
}
pub(super) fn connection(path: &str, body: &str) -> Result<ConnectionRef> {
    let r = decode::<RefV1>(body)?;
    if r.version != 1
        || !identifier(&r.id)
        || r.driver != "postgresql"
        || !matches!(
            r.environment.as_str(),
            "development" | "staging" | "production"
        )
    {
        return Err(Error::Invalid);
    }
    Ok(ConnectionRef {
        path: path.to_owned(),
        id: r.id,
        driver: r.driver,
        environment: r.environment,
    })
}
