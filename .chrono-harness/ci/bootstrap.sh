#!/bin/sh
set -eu

if ! command -v mise >/dev/null 2>&1; then
    : "${RUNNER_TEMP:?install mise to use the checks locally}"
    manager_dir=$(mktemp -d "$RUNNER_TEMP/openchrono-mise.XXXXXXXX")
    curl --fail --silent --show-error --location \
        https://github.com/jdx/mise/releases/download/v2026.11.12/mise-v2026.11.12-linux-x64 \
        --output "$manager_dir/mise"
    (cd "$manager_dir" && printf '%s  mise\n' \
        9c12c24f5eac6b6357e5265e2629166cc3005459037f5d747680a99e375ff2ab | sha256sum -c -)
    chmod 700 "$manager_dir/mise"
    export PATH="$manager_dir:$PATH"
    printf '%s\n' "$manager_dir" >> "${GITHUB_PATH:?missing Actions path file}"
fi

mise trust
if [ "${GITHUB_ACTIONS:-}" = true ]; then
    sh .chrono-harness/install-tools.sh
    mise install
fi

bin=.chrono-harness/bin
mkdir -p "$bin"
programs=$(jq -er '.tools[].program | select(startswith(".chrono-harness/bin/"))' .chrono-harness/config.json)
while IFS= read -r program; do
    case "${program#"$bin"/}" in */*|""|.|..) echo "Invalid tool path: $program" >&2; exit 1 ;; esac
    name=${program##*/}
    installed=$(mise which "$name")
    if [ -e "$program" ] && [ ! -L "$program" ]; then
        echo "A file already occupies the registered tool path: $program" >&2
        exit 1
    fi
    ln -sfn "$installed" "$program"
done <<EOF
$programs
EOF
if [ -n "${GITHUB_PATH:-}" ]; then
    printf '%s\n' "$PWD/$bin" >> "$GITHUB_PATH"
    mise bin-paths >> "$GITHUB_PATH"
fi
