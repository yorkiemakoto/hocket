//! The real index selects paths. Only a private index ever receives writes.
use super::*;
use tempfile::TempDir;

pub(in crate::workspace) struct Snapshot {
    pub scratch: TempDir,
    pub repo: PathBuf,
    pub head: String,
    pub tree: String,
}

fn line(cmd: &mut Command) -> Result<String> {
    let (status, bytes) = bounded_output(cmd, "Git response")?;
    if !status.success() {
        return Err(invalid("expected a readable Git checkout with a commit"));
    }
    let text = String::from_utf8(bytes).map_err(|_| invalid("expected UTF-8 paths"))?;
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_owned())
}

fn checkout(repo: &Path) -> Command {
    let mut cmd = git(repo);
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-c", "core.fsmonitor=false"]);
    cmd
}

fn head(repo: &Path) -> Result<String> {
    line(checkout(repo).args(["rev-parse", "--verify", "HEAD^{commit}"]))
}

fn tracked(repo: &Path) -> Result<Vec<u8>> {
    let (status, bytes) = limited_output(
        checkout(repo).args(["ls-files", "--stage", "-t", "-z"]),
        "tracked paths",
        32 << 20,
    )?;
    if !status.success() {
        return Err(invalid("cannot read the checkout index"));
    }
    Ok(bytes)
}

impl Snapshot {
    fn private_git(&self) -> Command {
        let mut cmd = git(&self.repo);
        cmd.env("GIT_DIR", self.scratch.path().join("store.git"))
            .env("GIT_WORK_TREE", &self.repo);
        cmd
    }

    pub fn capture(path: &Path, budget: u64) -> Result<Self> {
        if !path.is_absolute() {
            return Err(invalid("expected an absolute path to a Git checkout"));
        }
        let repo = path
            .canonicalize()
            .map_err(|_| invalid("cannot open Git checkout"))?;
        if repo.to_str().is_none()
            || Path::new(&line(
                checkout(&repo).args(["rev-parse", "--show-toplevel"]),
            )?)
            .canonicalize()?
                != repo
        {
            return Err(invalid("use the absolute path to the Git checkout root"));
        }
        let head_id = head(&repo)?;
        let scratch = tempfile::Builder::new()
            .prefix("hocket-snapshot-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        // A merge writes this absolute path into Git's line-based alternates file.
        if !scratch.path().is_absolute()
            || !scratch
                .path()
                .to_str()
                .is_some_and(|p| !p.contains(['\n', '\r']))
        {
            return Err(invalid(
                "expected an absolute single-line UTF-8 temporary directory",
            ));
        }
        let mut result = Self {
            scratch,
            repo,
            head: head_id,
            tree: String::new(),
        };
        let admin = result.scratch.path().join("store.git");
        // No user hooks, attributes, filters, object writes or index refreshes.
        let hash = oid(&result.head)?.kind();
        init_git(
            &admin,
            hash,
            gix::fs::Capabilities::probe_dir(result.scratch.path()),
            false,
        )?;
        fs::write(admin.join("HEAD"), "ref: refs/heads/snapshot\n")?;
        fs::write(
            admin.join("info/attributes"),
            "* -text -ident -filter -working-tree-encoding\n",
        )?;
        let index = tracked(&result.repo)?;
        let mut paths = File::create_new(admin.join("paths"))?;
        let mut bytes = 0;
        let mut has_links = false;
        let entries = std::str::from_utf8(&index).map_err(|_| invalid("expected UTF-8 paths"))?;
        for (i, entry) in entries.split_terminator('\0').enumerate() {
            if i >= MAX_FILES {
                return Err(Error::WorkspaceLimit("too many tracked paths".into()));
            }
            let (header, name) = entry
                .split_once('\t')
                .ok_or_else(|| invalid("invalid index entry"))?;
            let link = header.starts_with("H 120000 ");
            if !(link || header.starts_with("H 100644 ") || header.starts_with("H 100755 "))
                || !header.ends_with(" 0")
            {
                return Err(invalid(
                    "resolve conflicts and remove sparse entries or submodules first",
                ));
            }
            check_path(name)?;
            let file = result.repo.join(name);
            match file.symlink_metadata() {
                Err(e) if !link && e.kind() == std::io::ErrorKind::NotFound => continue, // tracked deletion
                Err(e) => return Err(e.into()),
                Ok(m) if link && m.is_symlink() && m.nlink() == 1 => {
                    let id = oid(header.split_whitespace().nth(2).unwrap_or_default())?;
                    charge(&mut bytes, links::verify(&file, id)?, budget)?;
                    has_links = true;
                }
                Ok(m) if !link && m.is_file() => charge(&mut bytes, m.len(), budget)?,
                Ok(_) => return Err(invalid("expected a regular tracked file")),
            }
            paths.write_all(name.as_bytes())?;
            paths.write_all(&[0])?;
        }
        drop(paths);
        run(result
            .private_git()
            .args(["update-index", "--add", "-z", "--stdin"])
            .stdin(File::open(admin.join("paths"))?))?;
        result.tree = line(result.private_git().arg("write-tree"))?;
        if has_links {
            super::entries(&open_store(&admin)?, oid(&result.tree)?)?;
        }
        if head(&result.repo)? != result.head || tracked(&result.repo)? != index {
            return Err(Error::WorkspaceConflict(
                "HEAD or Git index changed during capture".into(),
            ));
        }
        Ok(result)
    }

    pub fn source(&self) -> Result<(Repository, ObjectId)> {
        let repo = open_store(&self.scratch.path().join("store.git"))?;
        let commit = merge::commit(&repo, oid(&self.tree)?, None)?;
        Ok((repo, commit))
    }

    // Run only in the local CLI, after the user has reviewed the exact revision.
    pub fn apply(&self, patch: &str, expected_tree: &str) -> Result<()> {
        if patch.is_empty() || self.tree == expected_tree {
            return Err(invalid("no changes to apply"));
        }
        let admin = self.scratch.path().join("store.git");
        let copy = admin.join("check-index");
        fs::copy(admin.join("index"), &copy)?;
        let patch_file = admin.join("review.diff");
        fs::write(&patch_file, patch)?;
        let apply = |args: &[&str]| {
            let mut cmd = self.private_git();
            cmd.args(["apply", "--whitespace=nowarn"])
                .args(args)
                .arg(&patch_file);
            cmd
        };
        run(apply(&["--cached"]).env("GIT_INDEX_FILE", &copy))?;
        if line(
            self.private_git()
                .env("GIT_INDEX_FILE", &copy)
                .arg("write-tree"),
        )? != expected_tree
        {
            return Err(invalid("patch does not reproduce the verified trial"));
        }
        run(&mut apply(&["--index", "--check"])).map_err(|_| {
            Error::WorkspaceConflict(
                "patch no longer applies cleanly, check untracked paths".into(),
            )
        })?;
        run(&mut apply(&["--index"]))
    }
}

pub(in crate::workspace) fn read(dir: &Path, tree: &str, path: &str) -> Result<String> {
    check_path(path)?;
    let repo = open_store(&dir.join("store.git"))?;
    let root = repo.find_tree(oid(tree)?).map_err(git_error)?;
    let file = root
        .lookup_entry_by_path(path)
        .map_err(git_error)?
        .filter(|entry| entry.mode().is_blob())
        .ok_or_else(|| invalid("expected a file in this revision"))?;
    if repo.find_header(file.id()).map_err(git_error)?.size() > MAX_DIFF {
        return Err(Error::WorkspaceLimit("file exceeds 1 MiB".into()));
    }
    let blob = repo.find_blob(file.id()).map_err(git_error)?;
    String::from_utf8(blob.detach().data).map_err(|_| invalid("expected UTF-8 text"))
}

#[test]
fn approval_covers_the_whole_result_before_any_local_write() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().canonicalize().unwrap();
    run(git(&repo).args(["init", "-q", "--template="])).unwrap();
    let file = repo.join("file");
    fs::write(&file, "base\n").unwrap();
    run(git(&repo).args(["add", "file"])).unwrap();
    run(git(&repo).args([
        "-c",
        "user.name=Hocket",
        "-c",
        "user.email=test@localhost",
        "commit",
        "-qm",
        "base",
    ]))
    .unwrap();
    let link = repo.join("alias");
    std::os::unix::fs::symlink("file", &link).unwrap();
    run(git(&repo).args(["add", "alias"])).unwrap();
    let index = fs::read(repo.join(".git/index")).unwrap();
    fs::write(&file, "approved\n").unwrap();
    let expected = Snapshot::capture(&repo, 64).unwrap().tree;

    fs::write(&file, "local\n").unwrap();
    let snapshot = Snapshot::capture(&repo, 64).unwrap();
    let different = "--- a/file\n+++ b/file\n@@ -1 +1 @@\n-local\n+different\n";
    assert!(matches!(
        snapshot.apply(different, &expected),
        Err(Error::InvalidSpec(_))
    ));
    assert_eq!(fs::read(&file).unwrap(), b"local\n");
    assert_eq!(fs::read(repo.join(".git/index")).unwrap(), index);

    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("./file", &link).unwrap();
    assert!(matches!(
        Snapshot::capture(&repo, 64),
        Err(Error::InvalidSpec(_))
    ));
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("file", &link).unwrap();
    fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(".git/HEAD", &file).unwrap();
    assert!(matches!(
        Snapshot::capture(&repo, 64),
        Err(Error::InvalidSpec(_))
    ));
}
