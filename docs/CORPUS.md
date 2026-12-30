# 语料红线：业务语料不进公库

## 铁律

1. 仓库里**只允许**脱敏样例：`examples/**/*.js`、`crates/*/tests/**/*.js`。
2. 业务语料只放仓库外，或仓库根下被 `.gitignore` 忽略的目录（`znpt_graphql/`、`data/`、
   `corpus/`、`data.zip`）。忽略 ≠ 安全：**判据是 git 索引**。
3. 三条自动检查，任一条红就停：

   | 检查 | 位置 |
   |------|------|
   | 索引里 `.js` 路径与总量（≤ 512 KB） | `cargo run -p js2rust-audit`、CI `audit` job |
   | 索引里不许有 `data.zip` / `znpt_graphql/` / `corpus/` | 同上 |
   | 工作区出现的语料不得被 `git add` | CI 直接 `git ls-files` 复查 |

## 现状（2026-12-30）

- 远端仓库已**删除重建为空库**，本地 `main` 只有重建后的 10 个提交，历史里没有语料。
- 本地曾残留一条旧仓库的远程跟踪引用 `origin/master`（`fc39ba35`，686 个提交，
  带 `znpt_graphql/data.zip` 与整个 `data/**` 语料树）。**索引是干净的，但这比索引更危险**：
  一句 `git push --all` / `git push --mirror` 就会把它连同语料推回远端。已处置：

  ```bash
  git update-ref -d refs/remotes/origin/master            # 删掉陈旧引用
  git symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main
  git reflog expire --expire=now --all && git gc --prune=now   # 让语料 blob 真的从磁盘消失
  ```

  处置后 `git count-objects -vH` 为 **280 KiB / 227 个对象**（此前是几百 MB 级）。
- `cargo run -p js2rust-audit` 现在查两件事：**索引**里不许有语料（`.js` 只许 `examples/`
  与 `crates/*/tests/`，总量 ≤ 512 KB），以及**所有引用的历史**里不许出现
  `data.zip` / `znpt_graphql/` / `corpus/`。CI 里另用 shell 直接复查一遍索引。
- `.gitignore` 覆盖 `/znpt_graphql/`、`/data/`、`/data.zip`、`/corpus/`、`/corpus-private/`、
  `/.temp/`；audit 会检查这几行还在（删掉等于把门拆了）。

## 万一历史里又出现语料（需要 force-push，由仓库所有者手动执行）

```bash
# 1. 装工具（一次性）
pip install git-filter-repo

# 2. 备份：清历史是不可逆的重写
git clone --mirror https://github.com/jonathan197608/js2rust.git js2rust-backup.git

# 3. 在干净克隆上重写：删掉语料路径 + 大 blob
cd /path/to/js2rust
git filter-repo --force \
  --path znpt_graphql --invert-paths \
  --path data.zip --invert-paths

# 4. 复查：历史里不应再有 .js / data.zip
git log --all --pretty=format: --name-only | sort -u | grep -E '\.js$|data\.zip' || echo "干净"

# 5. force-push（所有协作者都要重新克隆）
git remote add origin git@github.com:jonathan197608/js2rust.git   # SSH，不用 HTTPS
git push --force --all && git push --force --tags
```

清理后的校验以 `cargo run -p js2rust-audit` 全绿 + GitHub 仓库搜索 `data.zip` 无结果为准。

## 本地怎么跑真语料

语料留在仓库外（例如 `D:\app\znpt_graphql\graph`），配置也留在仓库外，用绝对路径指过去：

```toml
# D:\work\znpt-js2rust.toml（不入库）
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

产物（清单、`.jshb`、基线）都落在 `OUT_DIR` / 该配置同目录，不会进仓库。
