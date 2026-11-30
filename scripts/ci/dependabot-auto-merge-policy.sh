#!/usr/bin/env bash
set -euo pipefail

# A major update of a direct runtime dependency can change the shipped
# behavior, so it waits for a human. Development and transitive majors are
# covered by the required CI gates.
updated="${UPDATED_DEPENDENCIES:-}"
auto_merge=false

if [[ -n "$updated" ]] && jq -e 'type == "array" and length > 0' <<< "$updated" >/dev/null 2>&1; then
  held="$(jq -r '.[]
    | select(.updateType == "version-update:semver-major" and .dependencyType == "direct:production")
    | .dependencyName' <<< "$updated")"
  if [[ -n "$held" ]]; then
    echo "Major updates of direct runtime dependencies are not auto-merged:"
    echo "$held"
  else
    auto_merge=true
  fi
else
  echo "No Dependabot metadata; auto merge is not enabled."
fi

echo "auto_merge=$auto_merge" >> "${GITHUB_OUTPUT:?GITHUB_OUTPUT is required}"
