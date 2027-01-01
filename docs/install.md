# Install Hocket

The `hocket` CLI and `hocketd` daemon run on macOS and Linux. The local
demo uses Git, `/bin/sh` and `du`. It works without starting the daemon,
configuring an agent or sending code to a model.

## Homebrew

This repository doubles as the tap. Add it once using the full Git URL.
Homebrew selects the archive for your OS and CPU, verifies its SHA-256
against the [tap formula](../Formula/hocket.rb) and installs both
`hocket` and `hocketd`. The stable release needs no Rust toolchain.

```sh
brew tap yorkiemakoto/hocket https://github.com/yorkiemakoto/hocket.git
brew install yorkiemakoto/hocket/hocket
hocket demo
```

No service starts automatically. To upgrade, run `brew update` and
`brew upgrade yorkiemakoto/hocket/hocket`. To remove both tools and
the tap, run `brew uninstall yorkiemakoto/hocket/hocket` followed by
`brew untap yorkiemakoto/hocket`.

For a development build, `brew install --HEAD yorkiemakoto/hocket/hocket`
compiles the main branch and installs Rust as a build dependency.
To switch from HEAD to stable, run `brew update`, uninstall the HEAD
build, then run the stable install command above.

## Release archives

The [latest release](https://github.com/yorkiemakoto/hocket/releases/latest)
includes `SHA256SUMS` and a compressed archive per target.

| System | `uname -m` | Archive suffix | Build host |
| --- | --- | --- | --- |
| macOS | `arm64` | `aarch64-apple-darwin` | macOS 15 |
| macOS | `x86_64` | `x86_64-apple-darwin` | macOS 15 Intel |
| Linux with glibc | `aarch64` | `aarch64-unknown-linux-gnu` | Ubuntu 24.04 |
| Linux with glibc | `x86_64` | `x86_64-unknown-linux-gnu` | Ubuntu 24.04 |

Download the archive for your machine and `SHA256SUMS` from the **same
release** into an empty directory. The example uses `v0.1.0` on Apple Silicon.
Set `archive` to the file you downloaded. On Linux you can substitute
`sha256sum -c -` for `shasum -a 256 -c -`.

```sh
(
  set -e
  archive=hocket-v0.1.0-aarch64-apple-darwin.tar.gz
  awk -v file="$archive" '$2 == file {print}' SHA256SUMS | shasum -a 256 -c -
  tar -xzf "$archive"
  cd "${archive%.tar.gz}"
  mkdir -p "$HOME/.local/bin"
  install -m 755 hocket hocketd "$HOME/.local/bin/"
  "$HOME/.local/bin/hocket" --version
  "$HOME/.local/bin/hocketd" --version
  "$HOME/.local/bin/hocket" demo
)
export PATH="$HOME/.local/bin:$PATH"
```

Keep `$HOME/.local/bin` on your `PATH` for future shells. Both executables
come from the same build. The checksums detect download damage. The macOS
archives do not include Apple notarization.

## From source

Install Git, Rust 1.95 or later with Cargo, and a C compiler for bundled
SQLite. From the repository root, run the following.

```sh
cargo build --release --locked -p hocket-cli -p hocketd
./target/release/hocket demo
```

## Run the demo

```sh
hocket demo
hocket demo --repo . --copies 4
```

The first command creates a small Git repository with 64 generated text
files. The second uses a trusted local repository's committed `HEAD`.
Run it at the Git root. Staged, unstaged and untracked files stay out of
the comparison. Git registers its worktrees in a temporary local clone
that borrows the original object store. It leaves your refs, index and
existing worktrees alone.

- Both sides start from the same commit. Each copy gets its own numbered
  `.hocket-demo-trial` file. Choose another repository if that path is tracked.
- The CLI runs the Hocket scheduler in process. It imports one base, forks
  the other workspaces, saves the edits and checks each in a fresh task.
  Git checks the same edits in retained detached worktrees.
- The report compares idle KiB from `du -sk`. It includes Git's worktree
  registrations and Hocket's workspace store, database and logs. The shared
  input is excluded. Filesystems can count shared blocks more than once.
  A small repository or a single copy may cost **more** with Hocket.
- The run uses a private temporary directory and removes it on completion.
  Allow space for all Git copies **plus** Hocket storage. Start with
  `--copies 1` on large repositories. The limit is 32 copies per side,
  with a 1 GiB workspace quota and the usual [workspace restrictions](workspaces.md).
  This demo runs fixed marker checks, without building or testing your project.

For timings with real project checks and builds, see the
[four-repository comparison](comparison.md#workspace-storage).
To start submitting tasks, follow the [two-terminal quickstart](../README.md#quickstart).
