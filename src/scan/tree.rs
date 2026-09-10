//! Lazy folder contents and tree selection.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{Category, Item, Safety};

impl Item {
    /// Reads immediate children, measuring each without following symlinks.
    pub fn load_children(path: &Path, safety: Safety, note: &str) -> io::Result<Vec<Self>> {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(io::Error::other(
                "not a directory (symlinks are not expanded)",
            ));
        }
        let mut children = Vec::new();
        for entry in fs::read_dir(path)? {
            children.push(Self::new(entry?.path(), safety, note));
        }
        children.sort_by(|a, b| b.size().cmp(&a.size()).then_with(|| a.path.cmp(&b.path)));
        Ok(children)
    }

    pub fn set_ticked(&mut self, on: bool) {
        self.ticked = on;
        if let Some(children) = &mut self.children {
            for child in children {
                child.set_ticked(on);
            }
        }
    }

    pub fn selected_bytes(&self) -> u64 {
        if self.ticked {
            self.size()
        } else {
            self.children.as_ref().map_or(0, |children| {
                children.iter().map(Self::selected_bytes).sum()
            })
        }
    }

    pub fn has_selection(&self) -> bool {
        self.ticked
            || self
                .children
                .as_ref()
                .is_some_and(|c| c.iter().any(Self::has_selection))
    }

    pub fn targets(&self, out: &mut Vec<(PathBuf, u64)>) {
        if self.ticked {
            out.push((self.path.clone(), self.size()));
        } else if let Some(children) = &self.children {
            for child in children {
                child.targets(out);
            }
        }
    }

    fn visible<'a>(&'a self, depth: usize, rows: &mut Vec<(&'a Self, usize)>) {
        rows.push((self, depth));
        if self.expanded {
            if let Some(children) = &self.children {
                for child in children {
                    child.visible(depth + 1, rows);
                }
            }
        }
    }

    fn find_mut(&mut self, path: &Path) -> Option<&mut Self> {
        if self.path == path {
            return Some(self);
        }
        self.children
            .as_mut()?
            .iter_mut()
            .find_map(|c| c.find_mut(path))
    }

    fn toggle_path(&mut self, path: &Path) -> bool {
        if self.path == path {
            self.set_ticked(!self.ticked);
            return true;
        }
        if self
            .children
            .as_mut()
            .is_some_and(|children| children.iter_mut().any(|child| child.toggle_path(path)))
        {
            // A child selection overrides deletion of the whole parent.
            self.ticked = false;
            return true;
        }
        false
    }

    fn remove_path(&mut self, path: &Path, bytes: u64) {
        if self.path != path && path.starts_with(&self.path) {
            self.bytes = self.bytes.map(|size| size.saturating_sub(bytes));
            if let Some(children) = &mut self.children {
                children.retain(|child| !child.path.starts_with(path));
                for child in children {
                    child.remove_path(path, bytes);
                }
            }
        }
    }
}

impl Category {
    pub fn visible_items(&self) -> Vec<(&Item, usize)> {
        let mut rows = Vec::new();
        for item in &self.items {
            item.visible(0, &mut rows);
        }
        rows
    }

    pub fn find_item_mut(&mut self, path: &Path) -> Option<&mut Item> {
        self.items.iter_mut().find_map(|item| item.find_mut(path))
    }

    pub fn toggle_path(&mut self, path: &Path) {
        self.items.iter_mut().any(|item| item.toggle_path(path));
    }

    pub fn remove_path(&mut self, path: &Path, bytes: u64) {
        self.items.retain(|item| !item.path.starts_with(path));
        for item in &mut self.items {
            item.remove_path(path, bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Kind;

    #[test]
    fn nested_selection_never_targets_an_ancestor_twice() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        fs::create_dir(&nested).unwrap();
        let keep = nested.join("keep");
        let remove = nested.join("remove");
        fs::write(&keep, vec![1; 4096]).unwrap();
        fs::write(&remove, vec![1; 8192]).unwrap();
        let mut root = Item::new(dir.path().to_path_buf(), Safety::Review, "review");
        root.children = Some(Item::load_children(dir.path(), root.safety, &root.note).unwrap());
        root.expanded = true;
        let child = &mut root.children.as_mut().unwrap()[0];
        child.children = Some(Item::load_children(&nested, child.safety, &child.note).unwrap());
        child.expanded = true;
        root.set_ticked(true);
        let mut cat = Category {
            kind: Kind::Downloads,
            items: vec![root],
            errors: 0,
        };
        assert_eq!(cat.visible_items().len(), 4);
        let mut targets = Vec::new();
        cat.items[0].targets(&mut targets);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].0, dir.path());
        cat.toggle_path(&keep);
        targets.clear();
        cat.items[0].targets(&mut targets);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].0, remove);
        assert_eq!(cat.ticked(), targets[0].1);
        assert!(cat.items[0].has_selection());
        assert!(!cat.items[0].ticked);
        assert_eq!(cat.find_item_mut(&keep).unwrap().safety, Safety::Review);
        cat.items[0].set_ticked(false);
        assert!(!cat.items[0].has_selection());
    }

    #[test]
    fn expansion_handles_empty_missing_files_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Item::load_children(dir.path(), Safety::Safe, "")
            .unwrap()
            .is_empty());
        assert!(Item::load_children(&dir.path().join("missing"), Safety::Safe, "").is_err());
        let file = dir.path().join("file");
        fs::write(&file, "x").unwrap();
        assert!(Item::load_children(&file, Safety::Safe, "").is_err());
        let outside = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        assert!(Item::load_children(&link, Safety::Safe, "").is_err());
        let children = Item::load_children(dir.path(), Safety::Safe, "").unwrap();
        assert!(children.iter().all(|child| !child.is_dir));
    }
}
