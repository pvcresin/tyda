#!/usr/bin/env bash
set -euo pipefail

# Only PRs that the auto-merge policy already accepted are merged here.
prs="$(gh pr list --author app/dependabot --base main --state open \
  --json number,isDraft,autoMergeRequest \
  --jq '.[] | select(.autoMergeRequest != null and (.isDraft | not)) | .number')"

for pr in $prs; do
  # A required check that has not started yet is missing from the required
  # list, so wait until no check is still running.
  read -r head running < <(gh pr view "$pr" --json headRefOid,statusCheckRollup --jq '
    [.headRefOid,
     ([.statusCheckRollup[]
       | select((.status // "COMPLETED") != "COMPLETED"
           or .state == "PENDING" or .state == "EXPECTED")] | length)]
    | @tsv')
  if [[ "$running" -ne 0 ]]; then
    echo "#$pr: $running checks are still running."
    continue
  fi

  status=0
  gh pr checks "$pr" --required >/dev/null 2>&1 || status=$?
  if [[ "$status" -ne 0 ]]; then
    echo "#$pr: required checks have not all passed (gh exit $status)."
    continue
  fi

  if gh pr merge "$pr" --squash --match-head-commit "$head"; then
    echo "#$pr: merged."
  else
    echo "::warning::#$pr passed the required checks but could not be merged."
  fi
done
