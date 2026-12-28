#!/bin/sh
# Exercise a trusted Chrono CD development checkout in a disposable Compose project.
set -eu
set +x
umask 077
fail() { printf '%s\n' "$*" >&2; exit 2; }
usage='Usage: sh rehearse.sh --plan CD_CHECKOUT | --run CD_CHECKOUT PUBLIC_GHCR_IMAGE@sha256:DIGEST'
case "$#:${1-}" in
    2:--plan|3:--run) ;;
    *) fail "$usage" ;;
esac
mode=$1
[ -d "$2" ] || fail 'Expected a Chrono CD development checkout'
checkout=$(CDPATH= cd -- "$2" && pwd -P)
image=${3-}
if [ "$mode" = --run ]; then
    printf '%s' "$image" | jq -eRs 'test("^ghcr[.]io/[a-z0-9._/-]+@sha256:[0-9a-f]{64}\\z")' >/dev/null ||
        fail 'Supply a digest-pinned public GHCR image for the synthetic service'
fi
[ -z "${DOCKER_HOST:-}${BUILDX_BUILDER:-}" ] || fail 'Select a local Docker context without endpoint or builder overrides'
context=$(docker context show)
docker context inspect "$context" | jq -e '
    length==1 and (.[0].Endpoints.docker.Host | startswith("unix://"))' >/dev/null ||
    fail 'This rehearsal requires a confirmed local Unix-socket Docker context'
# Reject a separately selected remote or shared builder. Do not change global defaults.
builder=$(docker --context "$context" buildx inspect)
printf '%s\n' "$builder" | awk -v ctx="$context" '
    $1=="Driver:" && $2=="docker" { integrated=1 }
    $1=="Endpoint:" { nodes++; if ($2!=ctx) mismatch=1 }
    END { exit !(integrated && nodes==1 && !mismatch) }
' || fail 'Expected the selected context’s integrated Docker builder'
src="$checkout/docker-compose.yml"
[ -f "$src" ] && [ -f "$checkout/dev/idp-seed.json" ] || fail 'Expected a Chrono CD development checkout'
stage=$(mktemp -d "${TMPDIR:-/tmp}/chrono-rehearse.XXXXXXXX")
project=$(basename "$stage" | tr '[:upper:].' '[:lower:]-')
# Retain the development recipe but expose only two dynamically allocated loopback ports.
cat >"$stage/local.yml" <<'LOCAL'
services:
  fake-idp:
    ports: !override ["127.0.0.1::9000"]
  mongo:
    ports: !reset []
  chrono-cd:
    ports: !override ["127.0.0.1::8080"]
LOCAL
printf 'Rehearsal: %s, evidence: %s\n' "$project" "$stage" >&2
docker --context "$context" compose --env-file /dev/null --project-directory "$checkout" \
    -p "$project" -f "$src" -f "$stage/local.yml" config --format json >"$stage/config.json"
jq -e --arg project "$project" --arg root "$checkout" '
    .name==$project and (.services|keys)==["chrono-cd","fake-idp","mongo"] and
    (.volumes==null or .volumes=={}) and
    (.networks|keys)==["default"] and (.networks.default.external!=true) and
    .networks.default.name==($project+"_default") and
    .services["chrono-cd"].build.context==$root and .services["chrono-cd"].build.dockerfile=="Dockerfile" and
    .services["fake-idp"].build.context==$root and .services["fake-idp"].build.dockerfile=="Dockerfile.fake-idp" and
    .services["fake-idp"].image==null and .services["chrono-cd"].image==null and
    .services.mongo.build==null and (.services.mongo.image|startswith("mongo:")) and
    all(.services[]; .network_mode==null and .container_name==null and
        .privileged!=true and .secrets==null and .configs==null) and
    ([.services[].volumes[]?]|length==1) and
    (.services["fake-idp"].volumes[0]|.target=="/seed" and .type=="bind" and
        .source==($root+"/dev") and .read_only==true) and
    ([.services[].ports[]?]|length==2 and all(.host_ip=="127.0.0.1" and .published==null)) and
    .services["fake-idp"].ports[0].target==9000 and .services["chrono-cd"].ports[0].target==8080 and
    (.services["chrono-cd"].environment |
        .CHRONO_CD_KUBE_BACKEND=="fake" and .CHRONO_CD_ATLAS_BACKEND=="fake" and
        .NYXID_BASE_URL=="http://fake-idp:9000" and .CHRONO_CD_MONGODB_URI=="mongodb://mongo:27017")
' "$stage/config.json" >/dev/null || fail 'Expected the isolated development recipe with fake backends'
printf '%s\n' 'Plan checked. Local control plane, simulated Kubernetes and Atlas. No workload pods.'
[ "$mode" = --run ] || exit 0
# Run only the reviewed, expanded model. Do not load a checkout's implicit override.
compose() {
    docker --context "$context" compose --env-file /dev/null --project-directory "$checkout" \
        -p "$project" -f "$stage/config.json" "$@"
}
existing=$(docker --context "$context" ps --all --quiet --filter "label=com.docker.compose.project=$project")
[ -z "$existing" ] || fail 'Project already exists'
trap 'compose down --volumes --rmi local --timeout 15 >&2 || exit 2' EXIT
trap 'exit 1' HUP INT TERM
compose up --build --detach --wait --wait-timeout 120 >&2
api=$(compose port chrono-cd 8080)
idp=$(compose port fake-idp 9000)
for address in "$api" "$idp"; do
    printf '%s' "$address" | jq -eRs 'test("^127[.]0[.]0[.]1:[0-9]+\\z")' >/dev/null ||
        fail 'Unexpected port binding'
done
request() {
    method=$1 route=$2 result=$3
    shift 3
    # Use only the synthetic provider. Keep its short-lived assertion out of argv and output.
    header=$(curl -q --noproxy '*' -fsS --max-time 10 --data '{"subject":"dev-user"}' \
        "http://$idp/dev/token" | jq -er '.token|select(type=="string" and length>0)|"X-NyxID-Identity-Token: "+.') || return 1
    printf '%s\n' "$header" | curl -q --noproxy '*' -sS --max-time 45 --request "$method" \
        --header @- --header 'Content-Type: application/json' --output "$stage/$result.json" \
        --write-out '%{http_code}' "$@" "http://$api/api/v1/$route"
}
# Compose can report a running process before HTTP is ready. Retry only a read.
curl -q --noproxy '*' -fsS --retry 5 --retry-connrefused --retry-max-time 20 --max-time 4 \
    "http://$idp/.well-known/jwks.json" >/dev/null
curl -q --noproxy '*' -fsS --retry 5 --retry-connrefused --retry-max-time 20 --max-time 4 \
    "http://$api/readyz" >"$stage/ready.json"
jq -e '.status=="ok"' "$stage/ready.json" >/dev/null || fail 'Local API did not report readiness'
target=projects/rehearsal/apps/preview
expect() {
    expected=$1
    shift
    status=$(request "$@") || fail 'Transport error. Inspect the isolated run before retrying.'
    [ "$status" = "$expected" ] || fail "Unexpected HTTP $status for $1 $2. Inspect $3.json"
}
expect 200 GET account account
jq -e '.can_deploy==true and .is_admin==false' "$stage/account.json" >/dev/null
expect 404 GET "$target" missing
jq -e '.error=="app_not_found"' "$stage/missing.json" >/dev/null
jq -n --arg image "$image" '{services:{web:{image:$image,port:8080,routes:["/"]}}}' >"$stage/create.json"
expect 201 PUT "$target" created --header 'If-Match: 0' --data-binary "@$stage/create.json"
jq -e '.generation==1 and .project=="rehearsal" and .name=="preview"' "$stage/created.json" >/dev/null
patch='{"services":{"web":{"health_path":"/healthz"}}}'
expect 200 PATCH "$target" updated --header 'If-Match: 1' --data-binary "$patch"
jq -e '.generation==2' "$stage/updated.json" >/dev/null
expect 409 PATCH "$target" stale --header 'If-Match: 1' --data-binary "$patch"
jq -e '.error=="stale_generation"' "$stage/stale.json" >/dev/null
expect 200 GET "$target/status" status
expect 200 GET "$target" final
jq -e --slurpfile old "$stage/created.json" --arg image "$image" '
    .generation==2 and .owner==$old[0].owner and .project=="rehearsal" and .name=="preview" and
    (.spec.services.web|.image==$image and .image_digest==($image|split("@")[1]) and
      .health_path=="/healthz" and .routes==["/"] and .port==8080)
' "$stage/final.json" >/dev/null
jq -ce --slurpfile final "$stage/final.json" --slurpfile stale "$stage/stale.json" '
    select((.phase|type=="string" and length>0) and (.services.web.pods|type=="array")) |
    {simulation:true, rejected:$stale[0].error, generation:$final[0].generation,
     phase, pods:(.services.web.pods|length)}' "$stage/status.json"
