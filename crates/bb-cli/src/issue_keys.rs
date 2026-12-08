use std::{collections::HashSet, env, sync::LazyLock};

static PROJECT_KEYS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    env::var_os("BB_JIRA_PROJECT_KEYS")
        .unwrap_or_default()
        .to_string_lossy()
        .split(',')
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .collect()
});

/// Detect Jira issue keys in first-seen order, starting with the branch.
pub fn detect(branch: &str, title: Option<&str>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    for text in std::iter::once(branch).chain(title) {
        for (project, key) in candidates(text) {
            if (PROJECT_KEYS.is_empty() || PROJECT_KEYS.contains(project)) && seen.insert(key) {
                keys.push(key.to_owned());
            }
        }
    }
    keys
}

fn candidates(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.match_indices('-').filter_map(|(dash, _)| {
        let project = project_before(&text[..dash])?;
        let number = text[dash + 1..]
            .split(|c: char| !c.is_alphanumeric())
            .next()?;
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let key = &text[dash - project.len()..dash + 1 + number.len()];
        Some((project, key))
    })
}

fn project_before(text: &str) -> Option<&str> {
    let prefix =
        text.trim_end_matches(|c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    let mut project = &text[prefix.len()..];
    // A key may follow a branch prefix such as "feature_", but cannot start
    // inside a word such as "fixAPP". Keep underscores within a valid project.
    if prefix.ends_with(char::is_alphanumeric) {
        project = project.split_once('_')?.1;
    }
    while !project.starts_with(|c: char| c.is_ascii_uppercase()) {
        project = project.split_once('_')?.1;
    }
    (project.len() >= 2).then_some(project)
}
