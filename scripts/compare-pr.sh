#!/usr/bin/env bash
set -euo pipefail

if [[ ! "$BASE" =~ ^[0-9a-f]{40}$ || ! "$HEAD_SHA" =~ ^[0-9a-f]{40}$ ]]; then
  echo "::error::Missing pull request revisions."
  exit 2
fi
if [[ -z "$PROJECT" || "$PROJECT" == /* || "/$PROJECT/" == */../* || "/$PROJECT/" == */.git/* ]]; then
  echo "::error::Choose a project directory inside the repository."
  exit 2
fi

# Strato reads committed trees directly. Leave the caller's checkout and index untouched.
repo=$(mktemp -d "$RUNNER_TEMP/strato-pr.XXXXXXXX")
trap 'rm -rf -- "$repo"' EXIT
git init -q "$repo"
GIT_TERMINAL_PROMPT=0 git -C "$repo" -c credential.helper= -c 'credential.helper=!gh auth git-credential' \
  fetch --no-tags --no-recurse-submodules "$REPOSITORY" "$BASE" "$HEAD_SHA" || exit 2
unset GH_TOKEN
mkdir -p -- "$repo/$PROJECT"
cd -- "$repo/$PROJECT"

status=0
"$STRATO" diff "$BASE...$HEAD_SHA" --output github || status=$?
echo "exit-code=$status" >> "$GITHUB_OUTPUT"
if [[ "$status" == 1 && "$STRATO_ADVISORY" == true ]]; then
  exit 0
fi
exit "$status"
