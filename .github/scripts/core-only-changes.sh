#!/usr/bin/env bash
set -euo pipefail

base_sha="${BASE_SHA:?BASE_SHA is required}"
head_sha="${HEAD_SHA:?HEAD_SHA is required}"

if [[ "${EVENT_NAME:?EVENT_NAME is required}" == "pull_request" ]]; then
  base_sha="$(git merge-base "$base_sha" "$head_sha")"
fi

changed_files="${RUNNER_TEMP:?RUNNER_TEMP is required}/changed-files"
git diff --name-only --no-renames -z "$base_sha" "$head_sha" > "$changed_files"

core_only=false
while IFS= read -r -d '' path; do
  if [[ "$path" != crates/core/* ]]; then
    core_only=false
    break
  fi
  core_only=true
done < "$changed_files"

echo "core_only=$core_only" >> "${GITHUB_OUTPUT:?GITHUB_OUTPUT is required}"
