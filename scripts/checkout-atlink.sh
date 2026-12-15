#!/usr/bin/env bash
# crates/core 用相对路径 ../../../atlink 引用协议库，也就是本仓库的同级目录。
# GitHub 只检出 clat，所以每个要编译的 job 都先把 atlink.rev 放到那个位置。
# 已有检出若版本相同则不动；工作区不干净时拒绝覆盖。
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
rev=$(tr -d '[:space:]' < "$root/atlink.rev")
[ -n "$rev" ] || { echo "atlink.rev is empty" >&2; exit 1; }
dest=$(cd "$root/.." && pwd)/atlink
url=https://github.com/artec/atlink.git

if [ -d "$dest/.git" ]; then
    current=$(git -C "$dest" rev-parse HEAD)
    if [ "$current" = "$rev" ]; then
        exit 0
    fi
    if [ -n "$(git -C "$dest" status --porcelain)" ]; then
        echo "atlink at $dest is dirty and is not $rev; refusing to replace it" >&2
        exit 1
    fi
    git -C "$dest" fetch --depth 1 origin "$rev"
    git -C "$dest" checkout --detach FETCH_HEAD
    exit 0
fi
if [ -e "$dest" ]; then
    echo "atlink path exists but is not a git checkout: $dest" >&2
    exit 1
fi
git init -q "$dest"
git -C "$dest" remote add origin "$url"
git -C "$dest" fetch --depth 1 origin "$rev"
git -C "$dest" checkout --detach FETCH_HEAD
