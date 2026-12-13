use super::*;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Exclusions {
    // Preserve the old registry's explicit paths, including non-UTF-8 names.
    pub excluded: Vec<NativePath>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub dotfiles: bool,
    #[serde(default)]
    pub patterns: Vec<String>,
}

impl Exclusions {
    pub fn new_location() -> Self {
        Self {
            hidden: true,
            dotfiles: true,
            ..Self::default()
        }
    }

    pub fn compile(&self) -> Result<Matcher> {
        let mut builders = std::array::from_fn::<_, 4, _>(|_| GlobSetBuilder::new());
        for raw in &self.patterns {
            let pattern = raw.strip_suffix('/').unwrap_or(raw);
            if pattern.is_empty()
                || pattern.contains('\\')
                || pattern.split('/').any(|c| matches!(c, "" | "." | ".."))
            {
                return Err("Use a name or relative pattern with / between folders.".into());
            }
            let group = usize::from(pattern.contains('/')) + 2 * usize::from(raw.ends_with('/'));
            builders[group].add(
                GlobBuilder::new(pattern)
                    .case_insensitive(true)
                    .literal_separator(true)
                    .backslash_escape(false)
                    .build()?,
            );
        }
        let [names, paths, dir_names, dir_paths] = builders;
        Ok(Matcher {
            names: names.build()?,
            paths: paths.build()?,
            dir_names: dir_names.build()?,
            dir_paths: dir_paths.build()?,
        })
    }
}

pub(super) struct Matcher {
    names: GlobSet,
    paths: GlobSet,
    dir_names: GlobSet,
    dir_paths: GlobSet,
}
impl Matcher {
    // The walker and event reconciliation only visit entries with an included parent.
    pub fn matches(&self, relative: &Path, dir: bool) -> bool {
        let Some(name) = relative.file_name() else {
            return false;
        };
        (!self.names.is_empty() && self.names.is_match(name))
            || (!self.paths.is_empty() && self.paths.is_match(relative))
            || (dir
                && ((!self.dir_names.is_empty() && self.dir_names.is_match(name))
                    || (!self.dir_paths.is_empty() && self.dir_paths.is_match(relative))))
    }
}
