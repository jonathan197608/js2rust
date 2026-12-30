# Corpus red line: business corpus never enters the public repository

## Iron rules

1. **Only** sanitized samples are allowed in the repository: `examples/**/*.js`,
   `crates/*/tests/**/*.js`.
2. Business corpus stays outside the repository, or in a directory at the repository root that is
   ignored by `.gitignore` (`znpt_graphql/`, `data/`, `corpus/`, `data.zip`). Ignored is not the same
   as safe: **the criterion is the git index**.
3. Three automated checks; any red one stops the line:

   | Check | Where |
   |-------|-------|
   | `.js` paths and total size in the index (≤ 512 KB) | `cargo run -p js2rust-audit`, the CI `audit` job |
   | No `data.zip` / `znpt_graphql/` / `corpus/` in the index | Same as above |
   | Corpus present in the working tree must never be `git add`ed | CI re-checks with a direct `git ls-files` |

## Current state (2026-12-30)

- The remote repository was **deleted and recreated empty**; local `main` holds only the 10 commits
  made since, and none of the history contains corpus.
- A stale remote-tracking ref to the old repository used to linger locally: `origin/master`
  (`fc39ba35`, 686 commits, carrying `znpt_graphql/data.zip` and the whole `data/**` corpus tree).
  **The index was clean, but this was more dangerous than a dirty index**: a single `git push --all` /
  `git push --mirror` would have pushed it, corpus and all, back to the remote. Remediated with:

  ```bash
  git update-ref -d refs/remotes/origin/master            # drop the stale ref
  git symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main
  git reflog expire --expire=now --all && git gc --prune=now   # make the corpus blobs actually disappear from disk
  ```

  Afterwards `git count-objects -vH` reports **280 KiB / 227 objects** (previously in the hundreds of
  megabytes).
- `cargo run -p js2rust-audit` now checks two things: no corpus in the **index** (`.js` only under
  `examples/` and `crates/*/tests/`, total ≤ 512 KB), and no `data.zip` / `znpt_graphql/` / `corpus/`
  in the **history of every ref**. CI additionally re-checks the index directly with shell commands.
- `.gitignore` covers `/znpt_graphql/`, `/data/`, `/data.zip`, `/corpus/`, `/corpus-private/`,
  `/.temp/`; audit verifies those lines are still present (deleting them removes the gate).

## If corpus ever shows up in history again (needs a force-push, performed manually by the owner)

```bash
# 1. Install the tool (one-off)
pip install git-filter-repo

# 2. Back up: cleaning history is an irreversible rewrite
git clone --mirror https://github.com/jonathan197608/js2rust.git js2rust-backup.git

# 3. Rewrite on a clean clone: drop the corpus paths and large blobs
cd /path/to/js2rust
git filter-repo --force \
  --path znpt_graphql --invert-paths \
  --path data.zip --invert-paths

# 4. Verify: history must no longer contain .js / data.zip
git log --all --pretty=format: --name-only | sort -u | grep -E '\.js$|data\.zip' || echo "clean"

# 5. Force-push (every collaborator must re-clone)
git remote add origin git@github.com:jonathan197608/js2rust.git   # SSH, not HTTPS
git push --force --all && git push --force --tags
```

The post-clean verification standard is `cargo run -p js2rust-audit` fully green plus a GitHub
repository search for `data.zip` returning nothing.

## Running the real corpus locally

Keep the corpus outside the repository (for example `D:\app\znpt_graphql\graph`) and keep the config
outside too, pointing at it with absolute paths:

```toml
# D:\work\znpt-js2rust.toml (not committed)
schema = "v4"

[corpus]
root = "D:/app/znpt_graphql/graph"
routes = ["routes/**/*.js"]
func = ["func/**/*.js"]
libs = ["js/*.js"]
```

```bash
cargo run -p cargo-js2rust -- check --config D:/work/znpt-js2rust.toml
```

Artifacts (manifest, `.jshb`, baseline) land in `OUT_DIR` or next to that config and never enter the
repository.
