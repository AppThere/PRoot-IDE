#!/usr/bin/env bash
# STD-001: requirement traceability. Lists every requirement ID in the spec
# and the test files that name it (Rust tests, Kotlin tests). Exit status is
# non-zero with --strict when any MUST requirement has no test.
#
#   scripts/req-coverage.sh            # table on stdout
#   scripts/req-coverage.sh --strict   # also fail on untested MUST ids
set -euo pipefail
cd "$(dirname "$0")/.."

spec=docs/spec/requirements.md
pattern='\b(ARC|PLT|AGT|EDT|UI|PRV|INF|TOK|FRG|SKL|A2U|SEC|NFR|STD)-[0-9]{3}\b'

# Test sources: Rust integration tests, Rust unit-test modules (everything
# after #[cfg(test)] in a source file) and Kotlin test source sets. A test
# names an id in its function name (agt_010_...) or in a comment (AGT-010).
mapfile -t files < <(
  { find core/crates -path '*/target' -prune -o \( -path '*/tests/*.rs' -o -name '*.rs' \) -print
    find shell -path '*/build' -prune -o -path '*Test*' -name '*.kt' -print
  } | sort -u
)

declare -A hits
for f in "${files[@]}"; do
  # Rust: only count ids that appear after a #[cfg(test)] marker, or in tests/.
  if [[ $f == *.rs && $f != */tests/* ]]; then
    body=$(awk '/#\[cfg\(test\)\]/{t=1} t' "$f")
  else
    body=$(cat "$f")
  fi
  # Test names use a2u_012 style as well as A2U-012.
  ids=$( { grep -oE "$pattern" <<<"$body" || true
           grep -oiE '\b(arc|plt|agt|edt|ui|prv|inf|tok|frg|skl|a2u|sec|nfr|std)_[0-9]{3}' <<<"$body" \
             | tr '[:lower:]_' '[:upper:]-' || true; } | sort -u)
  for id in $ids; do hits[$id]+="${f} "; done
done

strict=${1:-}
missing_must=0
total=0; covered=0
printf '| Requirement | Level | Tests |\n| --- | --- | --- |\n'
while read -r id; do
  line=$(grep -m1 -E "\`$id\`" "$spec" || true)
  # Declarative requirements carry no keyword; they are reported as "stated".
  level=stated
  if grep -q 'MUST' <<<"$line"; then level=MUST
  elif grep -q 'SHOULD' <<<"$line"; then level=SHOULD
  elif grep -q 'MAY' <<<"$line"; then level=MAY
  fi
  total=$((total + 1))
  if [[ -n ${hits[$id]:-} ]]; then
    covered=$((covered + 1))
    n=$(wc -w <<<"${hits[$id]}")
    printf '| %s | %s | %s file(s) |\n' "$id" "$level" "$n"
  else
    printf '| %s | %s | — |\n' "$id" "$level"
    [[ $level == MUST ]] && missing_must=$((missing_must + 1))
  fi
done < <(grep -oE "\`$pattern\`" "$spec" | tr -d '`' | sort -u)

printf '\n%d of %d requirements have at least one test; %d MUST requirements have none.\n' \
  "$covered" "$total" "$missing_must"
if [[ $strict == --strict && $missing_must -gt 0 ]]; then exit 1; fi
