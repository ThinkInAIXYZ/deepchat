use std::sync::OnceLock;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const SOURCE: &str = "-source";

static COMMIT: OnceLock<Option<&'static str>> = OnceLock::new();

static BUILD_ID: OnceLock<Option<String>> = OnceLock::new();

static RELEASE: OnceLock<bool> = OnceLock::new();

pub fn install(commit: Option<&'static str>, build_id: Option<&'static str>, release: bool) {
    let _ = COMMIT.set(commit);
    let _ = BUILD_ID.set(stamp(build_id));
    let _ = RELEASE.set(release_flag(release));
}

fn stamp(build_id: Option<&'static str>) -> Option<String> {
    #[cfg(debug_assertions)]
    if let Some(value) = std::env::var_os("DIM_TEST_BUILD_ID") {
        return value
            .to_str()
            .map(str::to_owned)
            .filter(|value| !value.is_empty());
    }
    build_id.map(str::to_owned)
}

fn release_flag(release: bool) -> bool {
    #[cfg(debug_assertions)]
    if let Some(value) = std::env::var_os("DIM_TEST_RELEASE_BUILD") {
        return value
            .to_str()
            .is_some_and(|value| !value.is_empty() && value != "0");
    }
    release
}

pub fn release() -> bool {
    RELEASE.get().copied().unwrap_or(false)
}

pub fn build_id() -> Option<&'static str> {
    BUILD_ID.get().and_then(|build_id| build_id.as_deref())
}

pub fn label(version: &str, release: bool, commit: Option<&str>) -> String {
    match (release, commit) {
        (true, _) => version.to_owned(),
        (false, Some(commit)) => format!("{version}{SOURCE}+{commit}"),
        (false, None) => format!("{version}{SOURCE}"),
    }
}

pub fn current() -> String {
    label(VERSION, release(), COMMIT.get().copied().flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_released_build_reports_its_version_alone() {
        assert_eq!(label("0.1.0-alpha.8", true, None), "0.1.0-alpha.8");
        assert_eq!(
            label("0.1.0-alpha.8", true, Some("02ebd4a1")),
            "0.1.0-alpha.8",
            "a release build never carries the -source mark or a commit"
        );
    }

    #[test]
    fn a_source_build_marks_itself_and_names_its_commit_when_it_has_one() {
        assert_eq!(
            label("0.1.0-alpha.8", false, Some("02ebd4a1")),
            "0.1.0-alpha.8-source+02ebd4a1"
        );
        assert_eq!(label("0.1.0-alpha.8", false, None), "0.1.0-alpha.8-source");
    }
}
