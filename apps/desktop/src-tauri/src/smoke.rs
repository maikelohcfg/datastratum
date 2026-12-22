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

pub(crate) fn milestone(step: &'static str) {
    if let Some(started) = STARTED.get() {
        eprintln!("smoke: {} ms: {step}", started.elapsed().as_millis());
    }
}

#[cfg(test)]
mod tests {
    /// Every milestone is a literal, so none can carry a path, a label or data.
    #[test]
    fn every_milestone_is_a_literal() {
        let sources = [
            include_str!("main.rs"),
            include_str!("workbench_windows/page.rs"),
            include_str!("workspaces.rs"),
        ];
        let mut calls = 0;
        for source in sources {
            for (at, _) in source.match_indices("smoke::milestone(") {
                let argument = &source[at + "smoke::milestone(".len()..];
                assert!(argument.starts_with('"'), "{}", &argument[..40]);
                let end = argument[1..].find('"').unwrap() + 1;
                assert!(argument[end + 1..].starts_with(')'), "{}", &argument[..40]);
                assert!(!argument[1..end].contains('{'), "{}", &argument[..end]);
                calls += 1;
            }
        }
        assert!(calls >= 10, "{calls}");
    }
}
