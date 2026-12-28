#!/bin/sh
# Local, supplemental runs. Leave the host's official check and its state alone.
set -eu
umask 077

fail() { printf '%s\n' "$*" >&2; exit 2; }
usage='Usage: sh verus.sh --list | --operation NAME | --all | --source FILE.rs'
case "$#:${1-}" in
  1:--list|1:--all|2:--operation|2:--source) ;;
  *) fail "$usage" ;;
esac
command -v jq >/dev/null || fail 'jq is required'
mode=$1
target=${2-}
if [ "$mode" = --source ]; then
    case "$target" in -*) fail 'Use ./ for a source name starting with a dash' ;; *.rs) ;; *) fail "$usage" ;; esac
    [ -f "$target" ] || fail "Source not found: $target"
    operations=source
else
    [ -f .chrono-harness/projects.json ] && [ -f .chrono-harness/FILEMAP.json ] ||
        fail 'Run from a project with a Chrono Harness registry, or use --source FILE.rs'
    # Accept the strict library recipe only. Never evaluate commands from project data.
    registry=$(jq -enc --slurpfile projects .chrono-harness/projects.json \
        --slurpfile map .chrono-harness/FILEMAP.json '
      if ($projects|length)!=1 or ($map|length)!=1 then error("expected one registry and one file map") else . end |
      [$projects[0].projects[] as $p | $p.actions[] |
          . + {plan:("test:"+($p.test_project//$p.id))}] as $actions |
      [$actions[] | select(.tool=="verus")] as $direct |
      $map[0].execution_plans as $plans |
      ([$map[0].files[].verification.roots[]? | [.operation,.path]] | unique) as $roots |
      if ($direct|length)==0 then error("no direct Verus operations") else . end |
      if ($direct | map([.operation,.argv[8]]) | sort) != $roots
        then error("proof roots and direct Verus actions disagree") else . end |
      $direct | map(
        .operation as $name | .argv[8] as $src | .argv[10] as $out |
        if (($name|test("^verify[.][A-Za-z0-9_-]+\\z")) and
            ($actions | map(select(.operation==$name)) | length)==1 and
            ($plans[.plan].operations | type=="array" and (index($name)!=null)) and
            ($src|test("^([A-Za-z0-9_.-]+/)*[A-Za-z0-9_.-]+[.]rs\\z")) and
            ($src|split("/")|index(".."))==null and ($src|startswith("-")|not) and
            ($out|endswith("/"+$name+".rlib")) and
            (.output_contract.version|type=="string" and length>0) and
            (.output_contract.commit|test("^[a-f0-9]{40}\\z")) and
            (.argv[4]|test("^[1-9][0-9]*\\z")) and
            .argv==["--crate-type=lib","--no-cheating","--no-external-by-default",
                    "--num-threads",.argv[4],"--output-json","--compile",
                    ("--emit=link="+$out+",dep-info="+$out+".d"),$src,"-o",$out,
                    "-Zchecksum-hash-algorithm=sha256"])
        then {name:$name,source:$src,threads:.argv[4],pin:.output_contract}
        else error("missing plan, duplicate name or unsupported recipe for "+$name) end
      )') || fail 'Inspect the project registration and run its supported procedure'
    if [ "$mode" = --list ]; then
        printf '%s\n' "$registry" | jq -r '.[] | [.name,.source,.pin.version] | @tsv'
        exit
    fi
    operations=$(printf '%s\n' "$registry" | jq -er --arg mode "$mode" --arg name "$target" '
        .[]|select($mode=="--all" or .name==$name)|.name') || fail 'Unknown direct Verus operation. Use --list.'
fi

command -v verus >/dev/null || fail 'Run with the project Verus executable on PATH'
stage=$(mktemp -d "${TMPDIR:-/tmp}/verus-local.XXXXXXXX")
printf 'Local evidence: %s\n' "$stage" >&2
count=0
failed=0
for name in $operations; do
    out="$stage/$name"
    if [ "$mode" = --source ]; then
        src=$target
        pin=null
        # Some Verus releases emit a library even without --compile.
        set -- --crate-type=lib --no-cheating --no-external-by-default --output-json -o "$out.rlib" "$src"
    else
        item=$(printf '%s\n' "$registry" | jq -ce --arg name "$name" '.[]|select(.name==$name)')
        src=$(printf '%s\n' "$item" | jq -er .source)
        threads=$(printf '%s\n' "$item" | jq -er .threads)
        pin=$(printf '%s\n' "$item" | jq -ce .pin)
        [ -f "$src" ] || fail "Missing proof source: $src"
        set -- --crate-type=lib --no-cheating --no-external-by-default --num-threads "$threads" \
            --output-json --compile "--emit=link=$out.rlib,dep-info=$out.rlib.d" \
            "$src" -o "$out.rlib" -Zchecksum-hash-algorithm=sha256
    fi
    count=$((count+1))
    rc=0
    verus "$@" >"$out.json" 2>"$out.stderr" || rc=$?
    printf '%s\n' "$rc" >"$out.exit"
    # Discard only our temporary compiler outputs. Keep the raw proof evidence.
    for file in "$out.rlib" "$out.rlib.d"; do
        if [ -f "$file" ]; then unlink "$file"; fi
    done
    if [ "$rc" = 0 ] && jq -es --argjson pin "$pin" --arg op "$name" --arg src "$src" '
        select(length==1) | .[0] | .verus as $v | .["verification-results"] as $r |
        select(($v.version|type=="string" and length>0) and ($v.commit|type=="string" and length>0) and
            ($pin==null or ($pin.version==$v.version and $pin.commit==$v.commit)) and
            $r.success==true and $r.errors==0 and $r["is-verifying-entire-crate"]==true and
            $r["encountered-error"]==false and $r["encountered-vir-error"]==false and
            ($r.verified|type=="number" and .>0 and floor==.)) |
        {operation:$op,source:$src,version:$v.version,commit:$v.commit,verified:$r.verified,errors:$r.errors}' \
        "$out.json" >"$out.summary"; then
        jq -c . "$out.summary"
    else
        failed=$((failed+1))
        printf '%s: proof or evidence check failed (Verus exit %s). Inspect %s.json and %s.stderr\n' \
            "$name" "$rc" "$out" "$out" >&2
    fi
done
printf 'Direct Verus runs: %s, failed: %s. Check separate models and caller tests independently.\n' "$count" "$failed" >&2
[ "$count" -gt 0 ] && [ "$failed" -eq 0 ]
