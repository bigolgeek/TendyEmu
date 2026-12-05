# Releasing TendyEmu

A release is a git tag. Pushing a tag starts the Release workflow
(`.github/workflows/release.yml`) on GitHub. It builds the Windows and Linux
archives and leaves a **draft** release on the Releases page; nothing is public
until you press Publish. You need nothing installed beyond `git` and Python 3.11
or newer.

## The steps

1. **Pick the version.** Semantic versioning: `0.1.1` for fixes, `0.2.0` for new
   features, `1.0.0` when the owner calls it 1.0. Edit the one line in
   `Cargo.toml`:

   ```
   [workspace.package]
   version = "0.2.0"
   ```

   If a core's save-state layout changed, add a row `(SystemKind, <new STATE_VERSION>, "<version>")`
   to `STATE_LAYOUT_RELEASES` in `crates/tendy-core/src/state.rs`: that table is what an older
   state's refusal reads to name the last release that could read it.

2. **Write the notes.** Every change that is worth telling a player about is a
   file `changelog.d/<issue-number>.md` with one or more lines (they become
   bullets). If a change has no fragment yet, add one now. Fragments left over
   from earlier work are fine: step 3 consumes them all.

3. **Assemble the changelog.**

   ```
   python scripts/changelog.py
   ```

   This writes the `## <version>` section at the top of `CHANGELOG.md`, groups
   the fragments under Added / Changed / Fixed, and **deletes the fragments it
   consumed** — `CHANGELOG.md` is their permanent record and git history keeps
   the rest. It refuses to run if that version already has a section (bump
   `Cargo.toml` instead) or if there are no fragments to assemble.

4. **Check the licence notices** (optional; the workflow runs it again):

   ```
   python scripts/third-party-licenses.py
   ```

   Exit code 0 is a pass. It writes `THIRD-PARTY-LICENSES.txt`, which is
   generated and git-ignored — never commit it.

5. **Commit and push.**

   ```
   git add -A
   git commit -m "Release 0.2.0"
   git push
   ```

6. **Tag and push the tag.**

   ```
   git tag v0.2.0
   git push origin v0.2.0
   ```

   The tag is `v` plus exactly the version in `Cargo.toml`; the workflow fails
   before building if they differ, or if `CHANGELOG.md` has no section for it.

7. **Wait.** Open the repository on GitHub → **Actions** → **Release**. The run
   has three jobs: `version`, `build` (one on Windows, one on Ubuntu) and
   `draft release`. All must be green.

8. **Check the draft.** On the repository's **Releases** page, open the draft
   named after the tag. It must hold `tendyemu-<version>-x86_64-pc-windows-msvc.zip`,
   `tendyemu-<version>-x86_64-unknown-linux-gnu.tar.gz` and `SHA256SUMS`, with
   the changelog section as the release notes. Each archive contains the
   `tendyemu` binary, `README.md`, `LICENSE-MIT`, `LICENSE-APACHE`,
   `THIRD-PARTY-LICENSES.txt` and `CHANGELOG.md`.

9. **Publish.** Press **Publish release**. That is the only step that makes the
   release public, and it is done by hand on purpose.

## Re-running a failed release

- **The build failed on the same tag.** Fix the cause, push the fix to the
  default branch, then open **Actions** → **Release** → the failed run →
  **Re-run all jobs**. The tag still points at the old commit, so if the fix
  must be in the release itself, use the next case instead.
- **The fix is a new commit.** A tag cannot move without rewriting it. Delete it
  both locally and on GitHub, then tag the fixed commit again:

  ```
  git tag -d v0.2.0
  git push origin :v0.2.0
  git tag v0.2.0
  git push origin v0.2.0
  ```

  If a draft release was already created, delete it on the Releases page first
  (or with `gh release delete v0.2.0`). The workflow also deletes its own draft
  before recreating it, but it refuses to touch a release that was already
  published.
- **Never publish a release whose workflow is red**, and never press Publish
  before checking the archives in step 8.

## Platforms

| Runner | Target | Archive |
|--------|--------|---------|
| `windows-latest` | `x86_64-pc-windows-msvc` | `.zip` |
| `ubuntu-22.04` | `x86_64-unknown-linux-gnu` | `.tar.gz` |

The Windows archive needs nothing extra: the C runtime is linked into the
executable, so it starts on a clean Windows install without the Visual C++
Redistributable. The Linux archive does need the ALSA and Wayland client
libraries (`libasound2`, `libwayland-client0` on Debian/Ubuntu), which every
desktop install already has.

The Linux archive is built on the oldest Ubuntu runner still offered by GitHub
(22.04), so it needs **glibc 2.35 or newer**: Ubuntu 22.04+, Debian 12+, Fedora
36+, or any distribution from 2022 onwards. A build on a newer Ubuntu would
raise that floor without anyone asking for it.

GitHub retires the `ubuntu-22.04` runner in April 2027. Before then the Linux
build must move into an `ubuntu:22.04` container on `ubuntu-24.04`, not onto a
newer runner, or the glibc floor rises with it.
