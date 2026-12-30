use crate::{
    config::StataBridgeConfig,
    discovery::{DiscoveryTrait, StataDiscovery, StataInstallation},
};
use directories::BaseDirs;
use std::{
    collections::HashSet,
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

const HELP_EXTENSIONS: &[&str] = &["sthlp", "hlp"];
const INCLUDE_EXTENSIONS: &[&str] = &["ihlp", "sthlp", "hlp"];
const MAX_DOCUMENT_BYTES: usize = 8 * 1024 * 1024;
const MAX_INCLUDE_DEPTH: usize = 24;
pub(super) const DEFAULT_ADOPATH: &str = "BASE;SITE;.;PERSONAL;PLUS;OLDPLACE";

pub(super) fn topic_key(topic: &str) -> Option<String> {
    let key = topic
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("_")
        .to_ascii_lowercase();
    valid_key(&key).then_some(key)
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 160
        && key.as_bytes()[0] != b'.'
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// A read-only index of the directories containing Stata help files.
pub struct HelpCatalog {
    directories: Vec<PathBuf>,
}

impl HelpCatalog {
    /// Build a catalog using explicitly ordered ado directories.
    pub fn from_ado_paths(directories: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            directories: directories.into_iter().collect(),
        }
    }

    /// Load the local help search paths from the configured Stata installation.
    pub fn discover() -> io::Result<Self> {
        Ok(Self::from_install_dir(&installation_root()?))
    }

    /// Load the ado search paths for a Stata installation the caller has selected.
    pub fn from_installation(installation: &StataInstallation) -> Self {
        Self::from_install_dir(&installation.install_dir)
    }

    fn from_install_dir(root: &Path) -> Self {
        let home = BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
        let user_ado = home.map(|home| {
            if cfg!(target_os = "macos") {
                home.join("Library/Application Support/Stata/ado")
            } else if cfg!(target_os = "windows") {
                PathBuf::from(r"C:\ado")
            } else {
                home.join("ado")
            }
        });
        let path = env::var("S_ADO").unwrap_or_else(|_| DEFAULT_ADOPATH.into());
        let mut seen = HashSet::new();
        let directories = path
            .split(';')
            .filter_map(|part| {
                let part = part.trim().trim_matches('"');
                match part {
                    "" => None,
                    "BASE" => Some(root.join("ado/base")),
                    "SITE" => Some(root.join("ado/site")),
                    "STATA" => Some(root.to_path_buf()),
                    "PERSONAL" => user_ado.as_ref().map(|ado| ado.join("personal")),
                    "PLUS" => user_ado.as_ref().map(|ado| ado.join("plus")),
                    "OLDPLACE" => user_ado.clone(),
                    _ => Some(PathBuf::from(part)),
                }
            })
            .filter(|directory| seen.insert(directory.clone()))
            .collect();
        Self { directories }
    }

    pub(super) fn document(&self, topic: &str) -> io::Result<Option<String>> {
        let Some(path) = self.resolve(topic, HELP_EXTENSIONS)? else {
            return Ok(None);
        };
        let mut text = String::new();
        let mut remaining = MAX_DOCUMENT_BYTES;
        self.expand(&path, &mut Vec::new(), &mut remaining, &mut text)?;
        Ok(Some(text))
    }

    fn resolve(&self, topic: &str, extensions: &[&str]) -> io::Result<Option<PathBuf>> {
        let mut seen = HashSet::new();
        let mut current = topic.to_owned();
        while valid_key(&current) {
            if !seen.insert(current.clone()) || seen.len() > MAX_INCLUDE_DEPTH {
                return Err(io::Error::other(format!(
                    "Circular or too many help aliases for {topic}"
                )));
            }
            for &extension in extensions {
                if let Some(path) = self.locate(&current, extension) {
                    return Ok(Some(path));
                }
            }
            let Some(target) = self.alias(&current, "help")? else {
                return Ok(None);
            };
            current = target.to_owned();
        }
        Ok(None)
    }

    fn locate(&self, key: &str, extension: &str) -> Option<PathBuf> {
        let prefix = key.get(..1)?;
        let name = format!("{key}.{extension}");
        self.directories.iter().find_map(|root| {
            [root.join(&name), root.join(prefix).join(&name)]
                .into_iter()
                .find(|file| file.is_file())
        })
    }

    fn alias(&self, key: &str, kind: &str) -> io::Result<Option<String>> {
        if !valid_key(key) {
            return Ok(None);
        }
        let names = [
            format!("{}{kind}_alias", &key[..1]),
            format!("{kind}_alias"),
        ];
        // Try each ado directory in order so an earlier installation keeps precedence.
        for root in &self.directories {
            for name in &names {
                let name = format!("{name}.maint");
                for file in [root.join(&name), root.join(&key[..1]).join(&name)] {
                    if file.is_file() {
                        let contents = read_help(&file, MAX_DOCUMENT_BYTES)?;
                        if let Some(value) = contents.lines().find_map(|line| {
                            let (name, value) = line.trim().split_once(char::is_whitespace)?;
                            (name == key).then_some(value.trim())
                        }) {
                            return Ok(Some(value.to_owned()));
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    pub(super) fn text_alias(&self, key: &str) -> Option<String> {
        self.alias(key, "smcl").ok().flatten()
    }

    fn expand(
        &self,
        path: &Path,
        stack: &mut Vec<PathBuf>,
        remaining: &mut usize,
        output: &mut String,
    ) -> io::Result<()> {
        let path = path.canonicalize()?;
        if stack.len() >= MAX_INCLUDE_DEPTH || stack.contains(&path) {
            return Err(io::Error::other(format!(
                "Circular or too deeply nested help include: {}",
                path.display()
            )));
        }
        let contents = read_help(&path, *remaining)?;
        *remaining -= contents.len();
        stack.push(path.clone());
        for line in contents.lines() {
            if let ["INCLUDE", "help", fragment] =
                line.split_whitespace().collect::<Vec<_>>().as_slice()
            {
                let target = self.resolve(fragment, INCLUDE_EXTENSIONS)?.ok_or_else(|| {
                    io::Error::other(format!(
                        "Help include {fragment} not found in {}",
                        path.display()
                    ))
                })?;
                self.expand(&target, stack, remaining, output)?;
            } else {
                output.push_str(line);
                output.push('\n');
            }
        }
        stack.pop();
        Ok(())
    }

    pub(super) fn suggestions(&self, topic: &str) -> Vec<String> {
        let mut names = HashSet::new();
        for root in &self.directories {
            collect_topics(root, &mut names);
            // Stata uses one-character subdirectories for installed packages.
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten() {
                    if entry
                        .file_name()
                        .to_str()
                        .is_some_and(|s| s.len() == 1 && valid_key(s))
                        && entry.path().is_dir()
                    {
                        collect_topics(&entry.path(), &mut names);
                    }
                }
            }
        }
        let mut matches = names
            .into_iter()
            .filter_map(|name| {
                let prefix = name.starts_with(topic);
                let edits = strsim::osa_distance(topic, &name);
                (prefix || (topic.len() >= 3 && edits <= (topic.len() / 3).clamp(1, 3)))
                    .then_some((!prefix, edits, name))
            })
            .collect::<Vec<_>>();
        matches.sort_unstable();
        matches
            .into_iter()
            .take(5)
            .map(|(_, _, name)| name)
            .collect()
    }
}

fn read_help(path: &Path, limit: usize) -> io::Result<String> {
    let mut text = String::new();
    fs::File::open(path)?
        .take((limit + 1) as u64)
        .read_to_string(&mut text)
        .map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("Cannot read Stata help file {}: {err}", path.display()),
            )
        })?;
    if text.len() > limit {
        return Err(io::Error::other(format!(
            "Stata help exceeds the document size limit: {}",
            path.display()
        )));
    }
    Ok(text)
}

fn collect_topics(root: &Path, names: &mut HashSet<String>) {
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| HELP_EXTENSIONS.contains(&e))
                && let Some(name) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| valid_key(s))
            {
                names.insert(name.to_owned());
            }
        }
    }
}

fn installation_root() -> io::Result<PathBuf> {
    let configured = match env::var_os("STATA_APP_PATH") {
        Some(path) => Some(PathBuf::from(path)),
        None => StataBridgeConfig::get_stata_path()?,
    };
    if let Some(path) = configured {
        if path.join("ado/base").is_dir() {
            return path.canonicalize();
        }
        return StataDiscovery
            .discover_from_path(&path)
            .filter(|stata| stata.install_dir.join("ado/base").is_dir())
            .map(|stata| stata.install_dir)
            .ok_or_else(|| io::Error::other(format!(
                "Stata help directory not found for {}. Check STATA_APP_PATH or stata-cli config.",
                path.display(),
            )));
    }
    StataDiscovery
        .select_matching_installation(&StataDiscovery.discover(), &|stata| {
            stata.install_dir.join("ado/base").is_dir()
        })
        .map(|stata| stata.install_dir)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Stata help files not found. Set STATA_APP_PATH to a Stata installation.",
            )
        })
}
