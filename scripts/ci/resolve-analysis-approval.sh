#!/usr/bin/env bash
set -euo pipefail

# Write analysis_approved=1 when the PR has approved-analysis-change, the last time
# it was added was by a maintainer or admin, and that was after the head commit
# arrived. The decision uses the PR state, not the event, because every label
# change re-runs Analysis: GitHub reads a required check only from the newest
# check suite of a workflow, so each run must report the full result.
# The first Analysis run for the head SHA marks when the commit arrived. A label
# added before that approved an older commit.

repository="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is required}"
pr_number="${PR_NUMBER:?PR_NUMBER is required}"
head_sha="${HEAD_SHA:?HEAD_SHA is required}"
output="${GITHUB_OUTPUT:?GITHUB_OUTPUT is required}"
label=approved-analysis-change

approve() {
  if [[ -n "${TYDA_PR_LABELS_JSON:-}" ]]; then
    labels="$(cat "$TYDA_PR_LABELS_JSON")"
  else
    labels="$(gh api "repos/$repository/issues/$pr_number/labels?per_page=100")"
  fi
  if [[ "$(jq -r --arg label "$label" 'any(.[]; .name == $label)' <<< "$labels")" != true ]]; then
    echo "The PR does not have $label."
    return 1
  fi

  if [[ -n "${TYDA_LABEL_EVENTS_JSON:-}" ]]; then
    events="$(cat "$TYDA_LABEL_EVENTS_JSON")"
  else
    events="$(gh api --paginate "repos/$repository/issues/$pr_number/events?per_page=100" \
      --jq '.[]' | jq -s .)"
  fi
  read -r labeled_at labeler < <(jq -r --arg label "$label" '
    [.[] | select(.event == "labeled" and .label.name == $label)]
    | last // {} | "\(.created_at // "") \(.actor.login // "")"' <<< "$events")
  if [[ -z "$labeled_at" || -z "$labeler" ]]; then
    echo "No labeled event found for $label."
    return 1
  fi

  if [[ -n "${TYDA_ANALYSIS_RUNS_JSON:-}" ]]; then
    runs="$(cat "$TYDA_ANALYSIS_RUNS_JSON")"
  else
    runs="$(gh api "repos/$repository/actions/workflows/analysis.yml/runs?head_sha=$head_sha&event=pull_request&per_page=100")"
  fi
  arrived_at="$(jq -r --arg head "$head_sha" '
    [.workflow_runs[] | select(.head_sha == $head) | .created_at] | min // ""' <<< "$runs")"
  # ISO 8601 UTC timestamps compare correctly as strings.
  if [[ -z "$arrived_at" || "$labeled_at" < "$arrived_at" ]]; then
    echo "$label was added before $head_sha arrived."
    return 1
  fi

  if [[ -n "${TYDA_LABELER_PERMISSION+x}" ]]; then
    permission="$TYDA_LABELER_PERMISSION"
  else
    permission="$(gh api "repos/$repository/collaborators/$labeler/permission" \
      --jq .permission 2>/dev/null || true)"
  fi
  if [[ "$permission" != admin && "$permission" != maintain ]]; then
    echo "Ignoring $label from $labeler (permission=$permission)."
    return 1
  fi
  echo "Analysis changes approved by $labeler ($permission)."
}

approved=0
if approve; then
  approved=1
fi
echo "analysis_approved=$approved" >> "$output"
