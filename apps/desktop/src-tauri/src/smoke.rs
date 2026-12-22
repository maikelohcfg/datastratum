//! Milestones a `--smoke-test` launch prints on stderr, with the milliseconds since it
//! started, so that a launch that never signals readiness shows how far it got and how
//! fast. A normal launch prints none of them. Each one is a fixed text: no path, window
//! label, name or data.

use std::{sync::OnceLock, time::Instant};

static STARTED: OnceLock<Instant> = OnceLock::new();

/// Called once, by a `--smoke-test` launch, before the application is built.
pub(crate) fn enable() {
    let _ = STARTED.set(Instant::now());
}

/// Whether this is a `--smoke-test` launch.
pub(crate) fn enabled() -> bool {
    STARTED.get().is_some()
}

pub(crate) fn milestone(step: &'static str) {
    if let Some(started) = STARTED.get() {
        eprintln!("smoke: {} ms: {step}", started.elapsed().as_millis());
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    fn sources(folder: &Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                found.push((path.display().to_string(), source));
            }
        }
    }

    /// Every milestone in the desktop's sources is a literal, so none can carry a path, a
    /// label or data.
    #[test]
    fn every_milestone_is_a_literal() {
        let mut found = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        let mut calls = 0;
        for (file, source) in &found {
            // This test names the call itself.
            if file.ends_with("smoke.rs") {
                continue;
            }
            for (at, _) in source.match_indices("milestone(") {
                let argument = &source[at + "milestone(".len()..];
                let context = &argument[..argument.len().min(60)];
                assert!(argument.starts_with('"'), "{file}: {context}");
                let end = argument[1..].find('"').unwrap() + 1;
                assert!(argument[end + 1..].starts_with(')'), "{file}: {context}");
                assert!(!argument[1..end].contains('{'), "{file}: {context}");
                calls += 1;
            }
        }
        assert!(calls >= 14, "{calls}");
    }
}
