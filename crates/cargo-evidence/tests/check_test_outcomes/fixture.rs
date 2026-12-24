//! A one-crate workspace with a SYS → HLR → LLR → TEST chain per
//! selector, written to a temp directory.

use std::fs;
use std::path::Path;

use evidence_core::schema_versions::TRACE;
use tempfile::TempDir;

pub struct Fixture {
    dir: TempDir,
}

impl Fixture {
    /// `test_module` is the body of the crate's `mod tests`; chain
    /// `i` ends in a TEST entry that selects `selectors[i]`.
    pub fn new(test_module: &str, selectors: &[&str]) -> Self {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("cert/trace")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"outcome-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            format!("#[cfg(test)]\nmod tests {{{test_module}}}\n"),
        )
        .unwrap();

        let fixture = Self { dir };
        for (file, table, id, layer) in [
            ("sys.toml", "requirements", "SYS", 1),
            ("hlr.toml", "requirements", "HLR", 2),
            ("llr.toml", "requirements", "LLR", 3),
            ("tests.toml", "tests", "TEST", 4),
        ] {
            let mut text = format!(
                "[schema]\nversion = \"{TRACE}\"\n\n[meta]\ndocument_id = \"{id}\"\nrevision = \"1.0\"\n"
            );
            for (index, selector) in selectors.iter().enumerate() {
                text.push_str(&format!(
                    "\n[[{table}]]\nid = \"{id}-{index}\"\ntitle = \"{id} {index}\"\nowner = \"soi\"\nuid = \"{}\"\n",
                    uid(layer, index)
                ));
                if layer > 1 {
                    text.push_str(&format!("traces_to = [\"{}\"]\n", uid(layer - 1, index)));
                }
                if layer == 4 {
                    text.push_str(&format!("test_selector = \"{selector}\"\n"));
                }
            }
            fs::write(fixture.path().join("cert/trace").join(file), text).unwrap();
        }
        fixture
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Uid of the TEST entry in chain `index`.
    pub fn test_uid(&self, index: usize) -> String {
        uid(4, index)
    }

    /// Uids of the SYS, HLR and LLR entries in chain `index`.
    pub fn requirement_uids(&self, index: usize) -> [String; 3] {
        [uid(1, index), uid(2, index), uid(3, index)]
    }

    /// Write a further file of the crate, for example `tests/x.rs`.
    pub fn write(&self, path: &str, text: &str) {
        let path = self.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

fn uid(layer: usize, index: usize) -> String {
    format!("{layer:08}-0000-4000-8000-{index:012}")
}
