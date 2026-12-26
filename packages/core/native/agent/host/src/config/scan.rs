//! Files that match a pattern.
use globset::GlobBuilder;
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
};

/// Patterns are for a few files. A folder with more entries is not worth holding up a model call.
const ENTRIES: usize = 20_000;

/// The files under `base` that match, sorted. A pattern without wildcards is a path.
pub fn files(base: &Path, pattern: &str) -> Vec<PathBuf> {
    let special = |part: &str| part.contains(['*', '?', '[', '{']);
    if !special(pattern) {
        let path = base.join(pattern);
        return if path.is_file() { vec![path] } else { vec![] };
    }
    // What comes before the first wildcard is where to start.
    let mut start = base.to_owned();
    let mut rest = Vec::new();
    for part in Path::new(pattern).components() {
        let text = part.as_os_str().to_string_lossy();
        if rest.is_empty() && (!matches!(part, Component::Normal(_)) || !special(&text)) {
            start.push(part);
        } else {
            rest.push(text.into_owned());
        }
    }
    let matcher = GlobBuilder::new(&rest.join("/"))
        .literal_separator(true)
        .build();
    let Ok(matcher) = matcher.map(|glob| glob.compile_matcher()) else {
        return vec![];
    };
    let depth = if rest.iter().any(|part| part.contains("**")) {
        32
    } else {
        rest.len()
    };
    let mut found = Vec::new();
    let mut visited = BTreeSet::new();
    let mut left = ENTRIES;
    let mut folders = vec![(start.clone(), 1)];
    while let Some((folder, level)) = folders.pop() {
        // Links can lead back up.
        if folder
            .canonicalize()
            .map_or(true, |real| !visited.insert(real))
        {
            continue;
        }
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            if left == 0 {
                return sorted(found);
            }
            left -= 1;
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name();
                if level < depth && name != "node_modules" && name != ".git" {
                    folders.push((path, level + 1));
                }
            } else if path
                .strip_prefix(&start)
                .is_ok_and(|inner| matcher.is_match(inner))
            {
                found.push(path);
            }
        }
    }
    sorted(found)
}

fn sorted(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths.sort();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards_stay_in_their_folder_and_links_do_not_loop() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        for path in ["a/one.md", "a/b/two.md", "a/b/.three.md", "a/no.txt"] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), "").unwrap();
        }
        std::os::unix::fs::symlink(root, root.join("a/loop")).unwrap();
        let names = |pattern: &str| {
            let found = files(root, pattern).into_iter();
            let found = found.map(|path| path.strip_prefix(root).unwrap().display().to_string());
            found.collect::<Vec<_>>()
        };
        assert_eq!(names("a/one.md"), ["a/one.md"]);
        assert_eq!(names("a/*.md"), ["a/one.md"]);
        assert_eq!(
            names("a/**/*.md"),
            ["a/b/.three.md", "a/b/two.md", "a/one.md"]
        );
        assert!(names("missing/*.md").is_empty());
    }
}
