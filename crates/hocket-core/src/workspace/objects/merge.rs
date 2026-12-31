//! Merge retained trees without a checkout or a writable input repository.
use super::*;

// Give merge-tree exactly one common ancestor even for unrelated synthetic
// imports and shallow stores. These commits never become input refs.
pub(super) fn commit(
    repo: &Repository,
    tree: ObjectId,
    parent: Option<ObjectId>,
) -> Result<ObjectId> {
    let parent = parent.map(|p| format!("parent {p}\n")).unwrap_or_default();
    let who = "Hocket <hocket@localhost> 1000000000 +0000";
    let data =
        format!("tree {tree}\n{parent}author {who}\ncommitter {who}\n\nWorkspace snapshot\n");
    repo.objects
        .write_buf(gix::objs::Kind::Commit, data.as_bytes())
        .map_err(git_error)
}

pub(in crate::workspace) fn merge(
    scratch: &Path,
    source: &Path,
    base: &str,
    theirs: &str,
    target: &Path,
    target_base: &str,
    ours: &str,
) -> Result<(Repository, ObjectId, String)> {
    let ours = oid(ours)?;
    let theirs = oid(theirs)?;
    if ours.kind() != theirs.kind() {
        return Err(invalid("merge requires matching Git object formats"));
    }
    let bare = scratch.join("store.git");
    init_git(
        &bare,
        ours.kind(),
        gix::fs::Capabilities::probe_dir(scratch),
        true,
    )?;
    fs::write(bare.join("HEAD"), format!("{target_base}\n"))?;
    let mut alternates = alternate(source);
    if target != source {
        alternates.push_str(&alternate(target));
    }
    fs::write(bare.join("objects/info/alternates"), alternates)?;
    // A tracked merge=union attribute must not silently resolve a conflict.
    fs::write(
        bare.join("info/attributes"),
        "* !merge -filter -text -ident -working-tree-encoding\n",
    )?;
    let repo = open_store(&bare)?;
    let base_tree = repo
        .find_object(oid(base)?)
        .map_err(git_error)?
        .peel_to_tree()
        .map_err(git_error)?
        .id;
    let ancestor = commit(&repo, base_tree, None)?;
    let left = commit(&repo, ours, Some(ancestor))?;
    let right = commit(&repo, theirs, Some(ancestor))?;
    let (status, bytes) = bounded_output(
        git(&bare).args([
            "-c",
            "merge.renames=false",
            "merge-tree",
            "--write-tree",
            "--name-only",
            "-z",
            &left.to_string(),
            &right.to_string(),
        ]),
        "merge output",
    )?;
    let output = std::str::from_utf8(&bytes).map_err(|_| git_error("invalid merge output"))?;
    let mut fields = output.split('\0');
    let tree = fields.next().unwrap_or_default();
    if status.code() == Some(1) {
        // Never publish Git's conflicted tree or expose conflict-marker blobs.
        let paths: Vec<_> = fields.take_while(|s| !s.is_empty()).take(20).collect();
        return Err(Error::WorkspaceConflict(format!(
            "merge conflicts in {paths:?}"
        )));
    }
    if !status.success() {
        return Err(git_error(format!(
            "merge-tree failed ({status}). Requires Git 2.38 or newer"
        )));
    }
    // Both inputs may be within the path limit yet exceed it in combination.
    entries(&repo, oid(tree)?)?;
    // Reuse an unchanged target base. Otherwise pin its selected tree as a
    // standalone base, so the resulting diff excludes pre-existing edits.
    let pinned = oid(target_base)?;
    let root = repo
        .find_commit(pinned)
        .map_err(git_error)?
        .tree_id()
        .map_err(git_error)?
        .detach();
    let baseline = if root == ours {
        pinned
    } else {
        commit(&repo, ours, None)?
    };
    Ok((repo, baseline, tree.to_owned()))
}
