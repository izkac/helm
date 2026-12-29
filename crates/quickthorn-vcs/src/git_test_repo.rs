use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub(super) struct Repo {
    pub root: PathBuf,
    pub cancel: AtomicBool,
}

impl Repo {
    pub fn new() -> Option<Self> {
        if !crate::installed() {
            eprintln!("Skipping real Git test: Git is unavailable");
            return None;
        }
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "quickthorn-git-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let repo = Self {
            root,
            cancel: AtomicBool::new(false),
        };
        repo.git(&["init", "-q"]);
        Some(repo)
    }

    pub fn git(&self, args: &[&str]) {
        crate::git(&self.root, args, &self.cancel).unwrap();
    }

    pub fn write(&self, name: &str, contents: &str) {
        let path = self.root.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    pub fn commit(&self, message: &str) {
        self.git_as_tester(&["commit", "-qam", message]).unwrap();
    }

    /// Run Git with a committer identity, for commits and merges.
    pub fn git_as_tester(&self, args: &[&str]) -> std::io::Result<Vec<u8>> {
        let identity = [
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=tester@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ];
        let args: Vec<&str> = identity.iter().chain(args).copied().collect();
        crate::git(&self.root, &args, &self.cancel)
    }

    pub fn head(&self) -> String {
        let out = crate::git(&self.root, &["rev-parse", "HEAD"], &self.cancel).unwrap();
        String::from_utf8(out).unwrap().trim().to_owned()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
