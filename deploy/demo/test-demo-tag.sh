#!/usr/bin/env bash
# Validates deploy/demo/DEMO_TAG:
#   - exists and is exactly one line,
#   - the line is `edge` or `X.Y.Z`,
#   - on a commit tagged `vX.Y.Z` (any tag on HEAD, or the tag being built), the line is `X.Y.Z`.
#   - a tag build (GITHUB_REF_TYPE=tag) that cannot ask git fails instead of passing.
# Overrides: DEMO_TAG_FILE=<path>, DEMO_TAG_GIT_TAG=<tags, one per line, or empty; unset means ask git>.
# Also runs the negative and positive guard cases; DEMO_TAG_SKIP_SELF=1 skips them (child calls).
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TAG_FILE=${DEMO_TAG_FILE:-$SCRIPT_DIR/DEMO_TAG}

check() {
  local file=$1 content tag expected
  if [ ! -f "$file" ]; then
    echo "FAIL: $file does not exist" >&2
    return 1
  fi
  content=$(cat "$file")
  if [ -z "$content" ]; then
    echo "FAIL: $file is empty" >&2
    return 1
  fi
  if [[ "$content" == *$'\n'* ]]; then
    echo "FAIL: $file must contain exactly one line" >&2
    return 1
  fi
  if ! [[ "$content" =~ ^(edge|[0-9]+\.[0-9]+\.[0-9]+)$ ]]; then
    echo "FAIL: $file says '$content'; expected 'edge' or 'X.Y.Z'" >&2
    return 1
  fi
  # Every tag on HEAD, not one picked by `git describe` (a commit tagged v0.1.0 and latest would
  # describe as either). DEMO_TAG_GIT_TAG overrides git for the self-test: tags, one per line.
  if [ "${DEMO_TAG_GIT_TAG+x}" = x ]; then
    tags=$DEMO_TAG_GIT_TAG
  elif tags=$(git -C "$(dirname "$file")" tag --points-at HEAD 2>/dev/null); then
    :
  elif [ "${GITHUB_REF_TYPE:-}" = tag ]; then
    # a tag build that cannot read its tags must not pass by seeing none
    echo "FAIL: building tag '${GITHUB_REF_NAME:-?}' but git cannot list the tags on HEAD" >&2
    return 1
  else
    tags=
  fi
  if [ "${GITHUB_REF_TYPE:-}" = tag ] && [ -n "${GITHUB_REF_NAME:-}" ]; then
    tags=$tags$'\n'$GITHUB_REF_NAME
  fi
  while IFS= read -r tag; do
    if [[ "$tag" =~ ^v([0-9]+\.[0-9]+\.[0-9]+)$ ]]; then
      expected=${BASH_REMATCH[1]}
      if [ "$content" != "$expected" ]; then
        echo "FAIL: $file says '$content' on tag $tag; expected '$expected'" >&2
        return 1
      fi
    fi
  done <<<"$tags"
}

check "$TAG_FILE"

if [ "${DEMO_TAG_SKIP_SELF:-0}" != 1 ]; then
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  failures=0
  case_file=$tmp/DEMO_TAG

  expect_fail() {
    local name=$1 content=$2 tag=$3
    printf '%s' "$content" >"$case_file"
    if DEMO_TAG_FILE=$case_file DEMO_TAG_GIT_TAG=$tag DEMO_TAG_SKIP_SELF=1 "$0" >"$tmp/out" 2>&1; then
      echo "FAIL: negative case '$name' should have failed" >&2
      failures=$((failures + 1))
    fi
  }

  expect_pass() {
    local name=$1 content=$2 tag=$3
    printf '%s' "$content" >"$case_file"
    if ! DEMO_TAG_FILE=$case_file DEMO_TAG_GIT_TAG=$tag DEMO_TAG_SKIP_SELF=1 "$0" >"$tmp/out" 2>&1; then
      echo "FAIL: positive case '$name' should have passed: $(cat "$tmp/out")" >&2
      failures=$((failures + 1))
    fi
  }

  case_file=$tmp/missing
  if DEMO_TAG_FILE=$case_file DEMO_TAG_GIT_TAG= DEMO_TAG_SKIP_SELF=1 "$0" >"$tmp/out" 2>&1; then
    echo "FAIL: negative case 'missing file' should have failed" >&2
    failures=$((failures + 1))
  fi

  expect_fail "latest" "latest" ""
  expect_fail "v0.1.0" "v0.1.0" ""
  expect_fail "empty file" "" ""
  expect_fail "two lines" $'edge\n0.1.0' ""
  expect_fail "trailing space" "edge " ""
  expect_fail "tagged v0.1.0 but file says edge" "edge" "v0.1.0"
  expect_fail "tagged v0.1.0 but file says 0.1" "0.1" "v0.1.0"
  expect_pass "tagged v0.1.0 and file 0.1.0" "0.1.0" "v0.1.0"
  expect_pass "untagged and file edge" "edge" ""

  # The real git path: a throw-away repo, no DEMO_TAG_GIT_TAG override, no GITHUB_* variables.
  # Without these cases a check that never asks git (or asks it the wrong way) still passes.
  git_case() { # name file-content expect(pass|fail) tags... ; runs the script against a repo with those tags on HEAD
    local name=$1 content=$2 expect=$3 repo t rc=0
    shift 3
    repo=$(mktemp -d "$tmp/repo.XXXXXX")
    git -C "$repo" init -q
    git -C "$repo" -c user.name=t -c user.email=t@example.invalid commit -q --allow-empty -m c
    for t in "$@"; do git -C "$repo" tag "$t"; done
    printf '%s' "$content" >"$repo/DEMO_TAG"
    env -u DEMO_TAG_GIT_TAG -u GITHUB_REF_TYPE -u GITHUB_REF_NAME DEMO_TAG_FILE="$repo/DEMO_TAG" DEMO_TAG_SKIP_SELF=1 "$0" >"$tmp/out" 2>&1 || rc=$?
    if [ "$expect" = pass ] && [ "$rc" != 0 ]; then
      echo "FAIL: git case '$name' should have passed: $(cat "$tmp/out")" >&2
      failures=$((failures + 1))
    elif [ "$expect" = fail ] && [ "$rc" = 0 ]; then
      echo "FAIL: git case '$name' should have failed" >&2
      failures=$((failures + 1))
    fi
  }
  git_case "v0.1.0 tag, file edge" "edge" fail v0.1.0
  git_case "v0.1.0 and latest on one commit, file edge" "edge" fail v0.1.0 latest
  git_case "latest and v0.1.0 on one commit, file edge" "edge" fail latest v0.1.0
  git_case "v0.1.0 tag, file 0.1.0" "0.1.0" pass v0.1.0
  git_case "v0.1.0 and latest, file 0.1.0" "0.1.0" pass v0.1.0 latest
  git_case "no tag, file edge" "edge" pass
  git_case "only latest, file edge" "edge" pass latest
  # a tag build that cannot ask git fails closed (not a repository: no tag information at all)
  nogit=$(mktemp -d "$tmp/nogit.XXXXXX")
  printf '%s' edge >"$nogit/DEMO_TAG"
  if env -u DEMO_TAG_GIT_TAG GIT_CEILING_DIRECTORIES="$tmp" GITHUB_REF_TYPE=tag GITHUB_REF_NAME=v0.1.0 DEMO_TAG_FILE="$nogit/DEMO_TAG" DEMO_TAG_SKIP_SELF=1 "$0" >"$tmp/out" 2>&1; then
    echo "FAIL: tag build outside a git repository should have failed" >&2
    failures=$((failures + 1))
  fi

  # the same, with a file that would be right for the tag: still no pass without tag information
  printf '%s' 0.1.0 >"$nogit/DEMO_TAG"
  if env -u DEMO_TAG_GIT_TAG GIT_CEILING_DIRECTORIES="$tmp" GITHUB_REF_TYPE=tag GITHUB_REF_NAME=v0.1.0 DEMO_TAG_FILE="$nogit/DEMO_TAG" DEMO_TAG_SKIP_SELF=1 "$0" >"$tmp/out" 2>&1; then
    echo "FAIL: tag build outside a git repository passed with a matching file" >&2
    failures=$((failures + 1))
  fi
  # the tag being built counts even when the checkout does not list it on HEAD
  repo=$(mktemp -d "$tmp/repo.XXXXXX")
  git -C "$repo" init -q
  git -C "$repo" -c user.name=t -c user.email=t@example.invalid commit -q --allow-empty -m c
  printf '%s' edge >"$repo/DEMO_TAG"
  if env -u DEMO_TAG_GIT_TAG GITHUB_REF_TYPE=tag GITHUB_REF_NAME=v0.1.0 DEMO_TAG_FILE="$repo/DEMO_TAG" DEMO_TAG_SKIP_SELF=1 "$0" >"$tmp/out" 2>&1; then
    echo "FAIL: tag build v0.1.0 with file edge passed because git listed no tag" >&2
    failures=$((failures + 1))
  fi

  if [ "$failures" -gt 0 ]; then
    echo "FAIL: $failures guard case(s) broken" >&2
    exit 1
  fi
fi

echo "PASS: DEMO_TAG is valid and the guard cases hold"
