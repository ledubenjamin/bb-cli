use std::{collections::HashSet, env, sync::LazyLock};

static PROJECT_KEYS: LazyLock<Option<HashSet<String>>> = LazyLock::new(|| {
    env::var_os("BB_JIRA_PROJECT_KEYS").map(|value| {
        value
            .to_string_lossy()
            .split(',')
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_owned)
            .collect()
    })
});

/// Detect Jira Cloud issue keys in first-seen order, starting with the branch.
pub fn detect(branch: &str, title: Option<&str>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    for text in std::iter::once(branch).chain(title) {
        for (project, key) in candidates(text) {
            if PROJECT_KEYS
                .as_ref()
                .is_none_or(|set| set.contains(project))
                && seen.insert(key)
            {
                keys.push(key.to_owned());
            }
        }
    }
    keys
}

fn candidates(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.match_indices('-').filter_map(|(dash, _)| {
        // Check the complete words on either side so mixed-case or alphanumeric
        // text cannot contribute a partial match. Underscores delimit branch words.
        let separator = |c: char| !c.is_alphanumeric();
        let project = text[..dash].rsplit(separator).next()?;
        let number = text[dash + 1..].split(separator).next()?;
        if project.len() < 2
            || !project.as_bytes()[0].is_ascii_uppercase()
            || !project
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            || number.is_empty()
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let key = &text[dash - project.len()..dash + 1 + number.len()];
        Some((project, key))
    })
}
