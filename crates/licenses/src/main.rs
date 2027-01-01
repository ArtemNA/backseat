//! Writes the license texts of every crate built into a program: their licenses ask for them,
//! with the authors' names, wherever the program goes.
//!
//!     cargo run -p licenses -- PACKAGE TARGET FILE
//!
//! tools/bundle.ps1 makes the installer's with it, web/build.sh the page's. A crate whose text
//! it cannot tell stops it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

const MIT: &str = include_str!("mit.txt");
const APACHE: &str = include_str!("../../deep_filter/LICENSE-APACHE");
/// Backseat's own license.
const OURS: &str = "MIT";

struct Crate {
    name: String,
    license: String,
    /// From this repository, not from a registry.
    local: bool,
    authors: Vec<String>,
    repository: String,
    dir: PathBuf,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [package, target, out] = args.as_slice() else {
        eprintln!("usage: licenses PACKAGE TARGET FILE");
        std::process::exit(2);
    };
    match write(package, target).and_then(|(n, text)| std::fs::write(out, text).map(|()| n).map_err(|e| format!("{out}: {e}"))) {
        Ok(n) => println!("{out}: the licenses of {n} crates"),
        Err(e) => {
            eprintln!("licenses: {e}");
            std::process::exit(1);
        }
    }
}

fn cargo(args: &[&str]) -> Result<String, String> {
    let out = Command::new(std::env::var_os("CARGO").unwrap_or("cargo".into())).args(args).output().map_err(|e| format!("cargo: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr)));
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

fn write(package: &str, target: &str) -> Result<(usize, String), String> {
    let known: serde_json::Value = serde_json::from_str(&cargo(&["metadata", "--locked", "--format-version", "1", "--filter-platform", target])?).map_err(|e| e.to_string())?;
    let mut crates = BTreeMap::new();
    for p in known["packages"].as_array().into_iter().flatten() {
        let text = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        let one = Crate {
            name: format!("{} {}", text("name"), text("version")),
            license: text("license"),
            local: p["source"].is_null(),
            authors: p["authors"].as_array().into_iter().flatten().filter_map(|a| a.as_str()).map(|a| a.split(" <").next().unwrap_or(a).to_string()).collect(),
            repository: text("repository"),
            dir: Path::new(&text("manifest_path")).parent().unwrap_or(Path::new("")).to_path_buf(),
        };
        crates.insert(one.name.clone(), one);
    }
    // What is really in the program: `metadata` also names what other programs here need.
    let tree = cargo(&["tree", "--locked", "--color", "never", "-p", package, "--target", target, "-e", "normal", "--prefix", "none", "--format", "{p}"])?;
    let mut texts: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
    let mut add = |of: String, text: String| {
        let key = text.split_whitespace().collect::<Vec<_>>().join(" ");
        texts.entry(key).or_insert_with(|| (text, BTreeSet::new())).1.insert(of);
    };
    let mut names = BTreeSet::new();
    for line in tree.lines() {
        let mut words = line.split(' ');
        let (Some(name), Some(version)) = (words.next(), words.next()) else { continue };
        let name = format!("{name} {}", version.trim_start_matches('v'));
        let one = crates.get(&name).ok_or(format!("{name} is not in cargo metadata"))?;
        if ours(one) || !names.insert(name) {
            continue;
        }
        for text in texts_of(one)? {
            add(format!("{} ({})", one.name, one.license), text);
        }
    }
    if names.is_empty() {
        return Err(format!("{package} has no crates of others"));
    }
    add("The Rust standard library (MIT OR Apache-2.0)".into(), mit("The Rust Project Contributors"));
    let mut said = String::new();
    // By the first crate of each, not by the text: a changed word moves nothing else.
    let mut all: Vec<_> = texts.into_values().collect();
    all.sort_by(|a, b| a.1.cmp(&b.1));
    for (text, of) in all {
        said += &format!("{}\n\n{}\n\n{}\n\n", "=".repeat(80), of.into_iter().collect::<Vec<_>>().join("\n"), text.replace("\r\n", "\n").trim_matches('\n'));
    }
    Ok((names.len(), said))
}

/// Backseat's own crate. By where it is too: many crates of others are under MIT as well, and
/// `deep_filter` is here but is somebody else's, under a license of its own.
fn ours(of: &Crate) -> bool {
    of.local && of.license == OURS
}

fn mit(whose: &str) -> String {
    MIT.replace("{WHOSE}", whose)
}

/// The licenses a crate may be taken under; none when it is under several at once.
fn choices(license: &str) -> Vec<String> {
    let said = license.replace('/', " OR ");
    if said.contains(" AND ") || said.contains('(') {
        return Vec::new();
    }
    said.split(" OR ").map(|l| l.trim().to_string()).collect()
}

fn is_license(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    // An icon or a page may be called so too.
    let text = ![".rs", ".html", ".svg", ".js", ".json"].iter().any(|e| name.ends_with(e));
    text && ["license", "licence", "copying", "copyright", "unlicense", "notice"].iter().any(|s| name.starts_with(s))
}

fn texts_of(of: &Crate) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    look(&of.dir, &mut found);
    found.sort();
    let choices = choices(&of.license);
    let may_be_mit = choices.iter().any(|l| l == "MIT");
    // Under MIT where there is the choice: the shortest text, and it names the authors. What lies
    // deeper is of others, and stays.
    let own = |p: &PathBuf| p.parent().is_some_and(|d| d == of.dir || d.parent() == Some(&of.dir) && d.file_name().is_some_and(|n| n.eq_ignore_ascii_case("licenses")));
    let is_mit = |p: &PathBuf| own(p) && p.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains("mit"));
    if may_be_mit && found.iter().any(is_mit) {
        found.retain(|p| is_mit(p) || !own(p));
    }
    let bare = !found.iter().any(own);
    let mut texts: Vec<String> = found.iter().map(|p| std::fs::read(p).map(|t| String::from_utf8_lossy(&t).into_owned()).map_err(|e| format!("{}: {e}", p.display()))).collect::<Result<_, _>>()?;
    if !bare {
        return Ok(texts);
    }
    // Some crates come without a text and only name the license.
    let whose = match (of.authors.is_empty(), of.repository.is_empty()) {
        (false, _) => of.authors.join(", "),
        (true, false) => format!("the authors of {}", of.repository),
        (true, true) => format!("the authors of {}", of.name),
    };
    if may_be_mit {
        texts.insert(0, mit(&whose));
    } else if choices.iter().any(|l| l == "Apache-2.0") {
        // Its last part, how to apply it, names the authors of deep_filter there.
        let end = APACHE.find("END OF TERMS AND CONDITIONS").ok_or("the Apache license has no end")?;
        texts.insert(0, format!("Copyright {whose}\n\n{}END OF TERMS AND CONDITIONS", &APACHE[..end]));
    } else {
        return Err(format!("{} ({}) has no license text", of.name, of.license));
    }
    Ok(texts)
}

/// Files with a license in a crate's folder, also those of code of others deeper in it.
fn look(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        if path.is_dir() {
            if name.eq_ignore_ascii_case("licenses") {
                found.extend(std::fs::read_dir(&path).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file()));
            } else if !matches!(name.as_str(), "tests" | "test" | "target" | "benches" | "examples") && !name.starts_with('.') {
                look(&path, found);
            }
        } else if is_license(&name) {
            found.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder that goes away with the test, also with a failed one.
    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `texts_of` a crate made of `files`.
    fn texts(name: &str, license: &str, files: &[(&str, &str)]) -> Result<Vec<String>, String> {
        let dir = Folder(std::env::temp_dir().join(format!("licenses-{}-{name}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        for (file, text) in files {
            let path = dir.0.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        texts_of(&Crate { name: name.into(), license: license.into(), local: false, authors: vec!["Ann".into()], repository: String::new(), dir: dir.0.clone() })
    }

    #[test]
    fn only_backseats_own_crates_are_left_out() {
        let of = |license: &str, local| Crate { name: "x 1.0.0".into(), license: license.into(), local, authors: Vec::new(), repository: String::new(), dir: PathBuf::new() };
        assert!(ours(&of(env!("CARGO_PKG_LICENSE"), true)));
        assert!(!ours(&of("MIT", false)), "a crate of others under the same license keeps its text");
        assert!(!ours(&of("MIT OR Apache-2.0", true)), "deep_filter");
    }

    #[test]
    fn mit_where_there_is_the_choice() {
        let files = [("LICENSE-MIT", "mit"), ("LICENSE-APACHE", "apache")];
        assert_eq!(texts("choice", "MIT OR Apache-2.0", &files).unwrap(), ["mit"]);
        assert_eq!(texts("slash", "Apache-2.0/MIT", &files).unwrap(), ["mit"]);
        assert_eq!(texts("both", "MIT AND Apache-2.0", &files).unwrap(), ["apache", "mit"]);
    }

    #[test]
    fn deeper_texts_count_and_tests_do_not() {
        let files = [("LICENSE", "own"), ("third/COPYING", "theirs"), ("tests/LICENSE", "font"), ("icons/copyright.svg", "an icon")];
        assert_eq!(texts("deep", "Apache-2.0", &files).unwrap(), ["own", "theirs"]);
        let files = [("LICENSES/MIT.txt", "mit"), ("LICENSES/Apache-2.0.txt", "apache"), ("third/COPYING", "theirs")];
        assert_eq!(texts("deep-choice", "MIT OR Apache-2.0", &files).unwrap(), ["mit", "theirs"]);
        // Only somebody else's text is not the crate's.
        assert!(texts("deep-only", "MPL-2.0", &[("third/COPYING", "theirs")]).is_err());
    }

    #[test]
    fn a_crate_without_a_text() {
        assert!(texts("bare", "MIT OR Apache-2.0", &[]).unwrap()[0].contains("Copyright (c) Ann"));
        let apache = &texts("apache", "Apache-2.0", &[]).unwrap()[0];
        assert!(apache.starts_with("Copyright Ann\n") && apache.contains("9. Accepting Warranty") && !apache.contains("Hendrik"), "{apache}");
        assert!(texts("unknown", "MPL-2.0", &[]).unwrap_err().contains("unknown (MPL-2.0) has no license text"));
    }
}
