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

## 现状（2026-12-29 处置）

- `znpt_graphql/` 已从索引移除（`git rm -r --cached`），磁盘文件保留；`.gitignore` 已加
  `/znpt_graphql/`、`/data/`、`/data.zip`、`/corpus/`。
- **历史提交里仍有语料**：`znpt_graphql/data.zip`（795,720 字节，432 个条目，
  其中 429 个 `.js`）已经推送到 `origin/master`。从当前树里删掉**不会**把它从历史里删掉，
  克隆者仍能取到那份 blob。要不要清历史由仓库所有者决定，清完必须 force-push。

## 清历史（需要 force-push，由仓库所有者手动执行）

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
git remote add origin https://github.com/jonathan197608/js2rust.git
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
